#include <QDir>
#include <QElapsedTimer>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QKeyEvent>
#include <QLockFile>
#include <QProcess>
#include <QPointer>
#include <QSaveFile>
#include <QStandardPaths>
#include <QTimer>
#include <QUrl>
#include <QWindow>
#include <QQmlExtensionPlugin>
#include <qqml.h>
#include <SDL3/SDL.h>
#include <sndfile.h>
#include <pwd.h>
#include <unistd.h>

#include <algorithm>
#include <array>
#include <vector>

class Controller : public QObject {
    Q_OBJECT
    Q_PROPERTY(bool active MEMBER active)
    Q_PROPERTY(bool connected READ connected NOTIFY connectedChanged)
public:
    explicit Controller(QObject *parent = nullptr) : QObject(parent) {
        // Use the input devices already made available to the active login seat.
        SDL_SetHint(SDL_HINT_JOYSTICK_HIDAPI, "0");
        SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, "1");
        if (!SDL_InitSubSystem(SDL_INIT_GAMEPAD))
            return;
        initialized = true;
        connect(&timer, &QTimer::timeout, this, &Controller::poll);
        timer.start(16);
    }

    ~Controller() override {
        for (auto *pad : pads)
            SDL_CloseGamepad(pad);
        if (initialized)
            SDL_QuitSubSystem(SDL_INIT_GAMEPAD);
    }

    bool connected() const { return !pads.empty(); }

signals:
    void action(QString name);
    void connectedChanged();

private:
    void poll() {
        if (!active)
            return;
        int count = 0;
        SDL_JoystickID *ids = SDL_GetGamepads(&count);
        const bool wasConnected = connected();
        for (auto it = pads.begin(); it != pads.end();) {
            if (!SDL_GamepadConnected(it.value())) {
                SDL_CloseGamepad(it.value());
                it = pads.erase(it);
            } else {
                ++it;
            }
        }
        for (int i = 0; ids && i < count; ++i) {
            if (!pads.contains(ids[i]))
                if (auto *pad = SDL_OpenGamepad(ids[i]))
                    pads.insert(ids[i], pad);
        }
        SDL_free(ids);
        if (wasConnected != connected())
            emit connectedChanged();

        SDL_Event event;
        while (SDL_PollEvent(&event)) {
            if (event.type != SDL_EVENT_GAMEPAD_BUTTON_DOWN)
                continue;
            switch (event.gbutton.button) {
                case SDL_GAMEPAD_BUTTON_DPAD_LEFT: emit action("left"); break;
                case SDL_GAMEPAD_BUTTON_DPAD_RIGHT: emit action("right"); break;
                case SDL_GAMEPAD_BUTTON_DPAD_UP: emit action("up"); break;
                case SDL_GAMEPAD_BUTTON_DPAD_DOWN: emit action("down"); break;
                case SDL_GAMEPAD_BUTTON_SOUTH: emit action("select"); break;
                case SDL_GAMEPAD_BUTTON_EAST: emit action("back"); break;
            }
        }
    }

    QTimer timer;
    QHash<SDL_JoystickID, SDL_Gamepad *> pads;
    bool active = false;
    bool initialized = false;
};

class GreeterAudio : public QObject {
    Q_OBJECT
    Q_PROPERTY(QUrl directory MEMBER directory)
    Q_PROPERTY(QWindow *window READ outputWindow WRITE setWindow NOTIFY windowChanged)
    Q_PROPERTY(bool active READ isActive WRITE setActive NOTIFY activeChanged)
    Q_PROPERTY(bool playing READ isPlaying NOTIFY playingChanged)
    Q_PROPERTY(bool startupPlaying READ isStartupPlaying WRITE setStartupPlaying NOTIFY startupPlayingChanged)
public:
    explicit GreeterAudio(QObject *parent = nullptr) : QObject(parent) {
        connect(&timer, &QTimer::timeout, this, &GreeterAudio::pump);
        connect(qGuiApp, &QGuiApplication::primaryScreenChanged, this, &GreeterAudio::updatePlayback);
    }

    ~GreeterAudio() override {
        if (player == this)
            player = nullptr;
        close();
    }

    bool isActive() const { return active; }
    bool isPlaying() const { return music != nullptr; }
    bool isStartupPlaying() const { return startupPlaying; }
    QWindow *outputWindow() const { return window; }

    void setWindow(QWindow *next) {
        if (window == next)
            return;
        if (window)
            window->disconnect(this);
        window = next;
        if (window) {
            connect(window, &QWindow::screenChanged, this, &GreeterAudio::updatePlayback);
            connect(window, &QWindow::visibleChanged, this, &GreeterAudio::updatePlayback);
            connect(window, &QObject::destroyed, this, &GreeterAudio::updatePlayback);
        }
        updatePlayback();
        emit windowChanged();
    }

    void setStartupPlaying(bool enabled) {
        if (startupPlaying == enabled)
            return;
        startupPlaying = enabled;
        if (startupPlaying) {
            bootClock.start();
        } else if (boot && bootFrame < fadeStart) {
            // An early skip still gets a short fade from the current sample.
            fadeStart = bootFrame;
            bootEnd = std::min(bootEnd, bootFrame + sampleRate / 4);
        }
        emit startupPlayingChanged();
    }

    void setActive(bool enabled) {
        if (active == enabled)
            return;
        active = enabled;
        updatePlayback();
        emit activeChanged();
    }

private:
    void updatePlayback() {
        // SDDM creates a window per screen. Keep one stream for the login
        // screen and leave it running when a popup or another output gets focus.
        const bool enabled = active && window && window->isVisible()
            && window->screen() == qGuiApp->primaryScreen();
        if (playbackActive == enabled)
            return;
        playbackActive = enabled;
        attempts = 0;
        if (playbackActive) {
            player = this;
            const auto driver = qEnvironmentVariable("SDL_AUDIO_DRIVER", qEnvironmentVariable("SDL_AUDIODRIVER"));
            const auto runtime = qEnvironmentVariable("XDG_RUNTIME_DIR");
            const auto server = qEnvironmentVariable("PULSE_SERVER");
            normalizeMixer = qgetenv("XDG_SESSION_CLASS") == "greeter"
                && !runtime.isEmpty() && (driver.isEmpty() || driver == "pulseaudio")
                && (server.isEmpty() || server == "unix:" + runtime + "/pulse/native")
                && !QStandardPaths::findExecutable(QStringLiteral("pactl")).isEmpty()
                && !QStandardPaths::findExecutable(QStringLiteral("python3")).isEmpty();
            preferPulse = false;
            outputPrepared = false;
            effectsReady = false;
            qGuiApp->installEventFilter(this);
            timer.start(1);
        } else {
            if (player == this)
                player = nullptr;
            qGuiApp->removeEventFilter(this);
            close();
        }
    }

public:
    Q_INVOKABLE void cue(const QString &name) {
        if (player && player != this) {
            player->cue(name);
            return;
        }
        if (!device)
            return;
        for (const auto &effect : effects) {
            if (name != QLatin1String(effect.name) || !effect.stream)
                continue;
            if (name == QLatin1String("move") && SDL_GetAudioStreamQueued(effect.stream) > 0)
                return;
            SDL_ClearAudioStream(effect.stream);
            SDL_PutAudioStreamData(effect.stream, effect.samples.data(),
                                   int(effect.samples.size() * sizeof(float)));
            SDL_FlushAudioStream(effect.stream);
            return;
        }
    }

    Q_INVOKABLE void resetVolume() {
        volume = 100;
        muted = false;
        if (player)
            player->applyVolume();
    }

signals:
    void windowChanged();
    void activeChanged();
    void playingChanged();
    void startupPlayingChanged();
    void volumeAdjusted(int percent, bool muted);

private:
    bool eventFilter(QObject *, QEvent *event) override {
        if (!playbackActive || event->type() != QEvent::KeyPress)
            return false;
        auto *key = static_cast<QKeyEvent *>(event);
        switch (key->key()) {
            case Qt::Key_VolumeUp:
                volume = std::min(volume + 5, 100);
                muted = false;
                break;
            case Qt::Key_VolumeDown:
                volume = std::max(volume - 5, 0);
                muted = false;
                break;
            case Qt::Key_VolumeMute:
                if (key->isAutoRepeat())
                    return true;
                muted = !muted;
                break;
            default:
                return false;
        }
        applyVolume();
        emit volumeAdjusted(volume, muted);
        return true;
    }

    void applyVolume() const {
        if (device)
            SDL_SetAudioDeviceGain(device, muted ? 0.0f : volume / 100.0f);
    }

    inline static int volume = 100;
    inline static bool muted = false;

    struct Effect {
        const char *name;
        float gain;
        SDL_AudioStream *stream = nullptr;
        std::vector<float> samples;
    };

    SNDFILE *open(const char *name, SF_INFO &info) const {
        const auto path = QFile::encodeName(directory.resolved(QUrl(QString::fromUtf8(name))).toLocalFile());
        return sf_open(path.constData(), SFM_READ, &info);
    }

    SDL_AudioStream *stream(const SF_INFO &info, float gain) {
        SDL_AudioSpec spec{SDL_AUDIO_F32, info.channels, info.samplerate};
        auto *result = SDL_CreateAudioStream(&spec, nullptr);
        if (result && !SDL_BindAudioStream(device, result)) {
            SDL_DestroyAudioStream(result);
            return nullptr;
        }
        if (result)
            SDL_SetAudioStreamGain(result, gain * 0.90f);
        return result;
    }

    void prepareMixer(bool stream) {
        timer.stop();
        auto *process = new QProcess(this);
        mixerProcess = process;
        QStringList arguments{directory.resolved(QUrl("prepare.py")).toLocalFile()};
        if (stream)
            arguments.append(QString::number(getpid()));
        auto done = [this, process, stream](bool success) {
            if (mixerProcess != process)
                return;
            mixerProcess = nullptr;
            process->deleteLater();
            if (!stream)
                preferPulse = success;
            if (playbackActive)
                timer.start(1);
        };
        connect(process, &QProcess::errorOccurred, this, [done](QProcess::ProcessError error) {
            if (error == QProcess::FailedToStart)
                done(false);
        });
        connect(process, &QProcess::finished, this, [done](int code, QProcess::ExitStatus status) {
            done(status == QProcess::NormalExit && code == 0);
        });
        process->start(QStringLiteral("python3"), arguments);
    }

    bool openDriver(const char *driver = nullptr) {
        if (driver)
            SDL_SetHint(SDL_HINT_AUDIO_DRIVER, driver);
        else
            SDL_ResetHint(SDL_HINT_AUDIO_DRIVER);
        if (!SDL_InitSubSystem(SDL_INIT_AUDIO))
            return false;
        device = SDL_OpenAudioDevice(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, nullptr);
        if (!device)
            SDL_QuitSubSystem(SDL_INIT_AUDIO);
        return device != 0;
    }

    bool connectDevice() {
        SDL_SetHint(SDL_HINT_AUDIO_DEVICE_STREAM_NAME, "PS5-WC Login");
        // Use the same per-user server for playback and volume commands.
        if (preferPulse) {
            qputenv("PULSE_SERVER", "unix:" + qgetenv("XDG_RUNTIME_DIR") + "/pulse/native");
            if (openDriver("pulseaudio"))
                return true;
        }
        if (SDL_getenv("SDL_AUDIO_DRIVER") || SDL_getenv("SDL_AUDIODRIVER"))
            return openDriver();
        // A configured sound server can still be starting or absent entirely
        // on a minimal system. ALSA is available on some such greeter seats.
        if (normalizeMixer)
            return openDriver("alsa") || openDriver();
        return openDriver() || openDriver("alsa");
    }

    void loadEffects() {
        for (auto &effect : effects) {
            const auto filename = QByteArray(effect.name) + ".mp3";
            SF_INFO cueInfo{};
            auto *file = open(filename.constData(), cueInfo);
            if (!file)
                continue;
            if (cueInfo.channels > 0 && cueInfo.channels <= 2 && cueInfo.frames > 0) {
                const bool move = QLatin1String(effect.name) == QLatin1String("move");
                const auto limit = move ? cueInfo.samplerate * 140 / 1000 : cueInfo.samplerate;
                const auto frames = std::min(cueInfo.frames, sf_count_t(limit));
                effect.samples.resize(size_t(frames * cueInfo.channels));
                const auto read = sf_readf_float(file, effect.samples.data(), frames);
                effect.samples.resize(size_t(read * cueInfo.channels));
                if (move) {
                    const auto attack = float(std::max(1, cueInfo.samplerate * 2 / 1000));
                    const auto release = float(std::max(1, cueInfo.samplerate * 12 / 1000));
                    for (sf_count_t frame = 0; frame < read; ++frame) {
                        const auto fade = std::min({1.0f, frame / attack, (read - 1 - frame) / release});
                        for (int channel = 0; channel < cueInfo.channels; ++channel)
                            effect.samples[frame * cueInfo.channels + channel] *= fade;
                    }
                }
                if (!effect.samples.empty())
                    effect.stream = stream(cueInfo, effect.gain);
            }
            sf_close(file);
        }
    }

    bool openTrack() {
        SF_INFO info{};
        track = open("music.mp3", info);
        if (!track || info.channels < 1 || info.channels > 2)
            return false;
        music = stream(info, 1.0f);
        if (!music)
            return false;
        channels = info.channels;
        sampleRate = info.samplerate;
        if (startupPlaying) {
            SF_INFO intro{};
            boot = open("boot.flac", intro);
            bootFrame = sf_count_t(bootClock.elapsed()) * sampleRate / 1000;
            bootEnd = intro.frames;
            fadeStart = std::max<sf_count_t>(0, bootEnd - sampleRate * 17 / 10);
            if (boot && (intro.channels != channels || intro.samplerate != sampleRate
                         || bootFrame >= bootEnd || sf_seek(boot, bootFrame, SEEK_SET) < 0)) {
                sf_close(boot);
                boot = nullptr;
            }
        }
        emit playingChanged();
        return true;
    }

    void readMusic(float *samples, sf_count_t frames) {
        while (frames > 0) {
            auto count = sf_readf_float(track, samples, frames);
            if (count == 0 && sf_seek(track, 0, SEEK_SET) == 0)
                count = sf_readf_float(track, samples, frames);
            if (count <= 0) {
                std::fill_n(samples, frames * channels, 0.0f);
                return;
            }
            samples += count * channels;
            frames -= count;
        }
    }

    void mixChunk() {
        const auto frames = sf_count_t(buffer.size() / channels);
        if (!boot) {
            readMusic(buffer.data(), frames);
            for (auto &sample : buffer)
                sample *= 0.25f;
            return;
        }

        // Keep a single SDL stream. The menu song begins under the last
        // part of the boot cue and continues on the same sample clock.
        const auto intro = sf_readf_float(boot, bootBuffer.data(), std::min(frames, bootEnd - bootFrame));
        const auto musicStart = std::min(intro, std::max<sf_count_t>(0, fadeStart - bootFrame));
        std::fill_n(buffer.begin(), musicStart * channels, 0.0f);
        readMusic(buffer.data() + musicStart * channels, frames - musicStart);
        for (sf_count_t frame = 0; frame < frames; ++frame) {
            const float t = frame < intro
                ? std::clamp(float(bootFrame + frame - fadeStart) / float(bootEnd - fadeStart), 0.0f, 1.0f)
                : 1.0f;
            const float blend = t * t * (3.0f - 2.0f * t);
            for (int channel = 0; channel < channels; ++channel) {
                const auto sample = frame * channels + channel;
                const float cue = frame < intro ? bootBuffer[sample] : 0.0f;
                buffer[sample] = 0.25f * blend * buffer[sample] + 3.4f * (1.0f - blend) * cue;
            }
        }
        bootFrame += intro;
        if (intro <= 0 || intro < frames || bootFrame >= bootEnd) {
            sf_close(boot);
            boot = nullptr;
        }
    }

    void pump() {
        if (mixerProcess)
            return;
        if (!device) {
            if (normalizeMixer && !outputPrepared) {
                outputPrepared = true;
                prepareMixer(false);
                return;
            }
            if (!connectDevice()) {
                if (++attempts < 20)
                    timer.start(attempts < 8 ? 100 : 350);
                else {
                    timer.stop();
                    qWarning("PS5-WC login audio: %s", SDL_GetError());
                }
                return;
            }
            applyVolume();
            if (normalizeMixer && QByteArray(SDL_GetCurrentAudioDriver()) == "pulseaudio") {
                prepareMixer(true);
                return;
            }
        }
        if (!music) {
            if (!openTrack()) {
                closeTrack();
                timer.stop();
                return;
            }
            timer.start(24);
        }
        const int chunkBytes = buffer.size() * sizeof(float);
        int queued = SDL_GetAudioStreamQueued(music);
        while (queued >= 0 && queued < chunkBytes) {
            mixChunk();
            if (!SDL_PutAudioStreamData(music, buffer.data(), chunkBytes))
                break;
            queued += chunkBytes;
        }
        if (!effectsReady) {
            effectsReady = true;
            loadEffects();
        }
    }

    void closeTrack() {
        if (music) {
            SDL_DestroyAudioStream(music);
            music = nullptr;
            emit playingChanged();
        }
        if (track) {
            sf_close(track);
            track = nullptr;
        }
        if (boot) {
            sf_close(boot);
            boot = nullptr;
        }
    }

    void close() {
        timer.stop();
        if (mixerProcess) {
            mixerProcess->disconnect(this);
            mixerProcess->kill();
            mixerProcess->deleteLater();
            mixerProcess = nullptr;
        }
        for (auto &effect : effects) {
            SDL_DestroyAudioStream(effect.stream);
            effect.stream = nullptr;
        }
        closeTrack();
        if (device) {
            SDL_CloseAudioDevice(device);
            device = 0;
            SDL_QuitSubSystem(SDL_INIT_AUDIO);
        }
    }

    QUrl directory;
    QPointer<QWindow> window;
    QElapsedTimer bootClock;
    QTimer timer;
    QProcess *mixerProcess = nullptr;
    SDL_AudioDeviceID device = 0;
    SDL_AudioStream *music = nullptr;
    SNDFILE *track = nullptr;
    SNDFILE *boot = nullptr;
    sf_count_t bootFrame = 0;
    sf_count_t bootEnd = 0;
    sf_count_t fadeStart = 0;
    std::array<float, 4096> buffer{};
    std::array<float, 4096> bootBuffer{};
    // Each cue leaves enough peak headroom to play over the music bed.
    std::array<Effect, 4> effects{{{"move", 4.0f}, {"select", 2.1f}, {"back", 2.1f}, {"dialog", 2.1f}}};
    int channels = 0;
    int sampleRate = 0;
    int attempts = 0;
    bool startupPlaying = false;
    bool active = false;
    bool playbackActive = false;
    inline static GreeterAudio *player = nullptr;
    bool normalizeMixer = false;
    bool preferPulse = false;
    bool outputPrepared = false;
    bool effectsReady = false;
};

static bool claimBootWelcome(const QDir &home, const QByteArray &bootId) {
    if (bootId.isEmpty() || !home.isAbsolute())
        return false;

    const QString path = home.filePath(".ps5-wc-welcome-boot");
    QLockFile lock(path + ".lock");
    if (!lock.tryLock(0))
        return false;

    QFile marker(path);
    if (marker.open(QIODevice::ReadOnly)) {
        if (marker.readLine(64).trimmed() == bootId)
            return false;
        marker.close();
    }

    // Record the animation before displaying it. Skips and interrupted
    // greeters already count as having started this boot's Welcome.
    QSaveFile next(path);
    return next.open(QIODevice::WriteOnly)
        && next.write(bootId + '\n') == bootId.size() + 1
        && next.commit();
}

class GreeterStartup : public QObject {
    Q_OBJECT
public:
    using QObject::QObject;

    Q_INVOKABLE bool claimWelcome() const {
        const passwd *account = getpwuid(geteuid());
        if (!account)
            return false;
        // Developer previews can replay Welcome without writing to their home.
        if (QByteArray(account->pw_name) != "sddm")
            return true;

        QFile kernelBootId("/proc/sys/kernel/random/boot_id");
        if (!kernelBootId.open(QIODevice::ReadOnly))
            return false;
        return claimBootWelcome(QDir(QFile::decodeName(account->pw_dir)),
                                kernelBootId.readLine(64).trimmed());
    }
};

class GreeterLoginManager : public QObject {
    Q_OBJECT
    Q_PROPERTY(bool available READ available CONSTANT)
public:
    using QObject::QObject;

    bool available() const {
        return QFileInfo::exists("/usr/libexec/ps5-wc-login-manager-beta")
            && QFileInfo::exists("/run/ps5-wc-login-manager-sddm.sock");
    }

    Q_INVOKABLE void request(const QString &manager) {
        if (pending || (manager != "GDM" && manager != "SDDM"))
            return;

        auto *process = new QProcess(this);
        pending = process;
        connect(process, QOverload<int, QProcess::ExitStatus>::of(&QProcess::finished),
                this, [this, process](int code, QProcess::ExitStatus status) {
            complete(process, code == 0 && status == QProcess::NormalExit);
        });
        connect(process, &QProcess::errorOccurred, this, [this, process](QProcess::ProcessError error) {
            if (error == QProcess::FailedToStart)
                complete(process, false);
        });
        process->start("/usr/libexec/ps5-wc-login-manager-beta", {"request", manager});
    }

signals:
    void finished(bool success);

private:
    void complete(QProcess *process, bool success) {
        pending = nullptr;
        process->deleteLater();
        emit finished(success);
    }

    QProcess *pending = nullptr;
};

class ControllerPlugin : public QQmlExtensionPlugin {
    Q_OBJECT
    Q_PLUGIN_METADATA(IID QQmlExtensionInterface_iid)
public:
    using QQmlExtensionPlugin::QQmlExtensionPlugin;
    void registerTypes(const char *uri) override {
        qmlRegisterType<Controller>(uri, 1, 0, "Controller");
        qmlRegisterType<GreeterAudio>(uri, 1, 0, "GreeterAudio");
        qmlRegisterType<GreeterStartup>(uri, 1, 0, "GreeterStartup");
        qmlRegisterType<GreeterLoginManager>(uri, 1, 0, "GreeterLoginManager");
    }
};

#include "controller.moc"
