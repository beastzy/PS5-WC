#include <QDir>
#include <QElapsedTimer>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QKeyEvent>
#include <QLockFile>
#include <QProcess>
#include <QSaveFile>
#include <QTimer>
#include <QUrl>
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
    Q_PROPERTY(bool active READ isActive WRITE setActive NOTIFY activeChanged)
    Q_PROPERTY(bool playing READ isPlaying NOTIFY playingChanged)
    Q_PROPERTY(bool startupPlaying READ isStartupPlaying WRITE setStartupPlaying NOTIFY startupPlayingChanged)
public:
    explicit GreeterAudio(QObject *parent = nullptr) : QObject(parent) {
        connect(&timer, &QTimer::timeout, this, &GreeterAudio::pump);
    }

    ~GreeterAudio() override { close(); }

    bool isActive() const { return active; }
    bool isPlaying() const { return music != nullptr; }
    bool isStartupPlaying() const { return startupPlaying; }

    void setStartupPlaying(bool enabled) {
        if (startupPlaying == enabled)
            return;
        startupPlaying = enabled;
        if (startupPlaying)
            bootClock.start();
        closeTrack();
        if (active)
            timer.start(1);
        emit startupPlayingChanged();
    }

    void setActive(bool enabled) {
        if (active == enabled)
            return;
        active = enabled;
        attempts = 0;
        if (active) {
            qGuiApp->installEventFilter(this);
            timer.start(1);
        } else {
            qGuiApp->removeEventFilter(this);
            close();
        }
        emit activeChanged();
    }

    Q_INVOKABLE void cue(const QString &name) {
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
        applyVolume();
    }

signals:
    void activeChanged();
    void playingChanged();
    void startupPlayingChanged();
    void volumeAdjusted(int percent, bool muted);

private:
    bool eventFilter(QObject *, QEvent *event) override {
        if (!active || event->type() != QEvent::KeyPress)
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

    bool connectDevice() {
        if (!SDL_InitSubSystem(SDL_INIT_AUDIO))
            return false;
        ownsAudio = true;
        device = SDL_OpenAudioDevice(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, nullptr);
        if (device || SDL_getenv("SDL_AUDIO_DRIVER"))
            return device != 0;

        // A greeter may have direct seat access to ALSA before a user audio server exists.
        SDL_QuitSubSystem(SDL_INIT_AUDIO);
        ownsAudio = false;
        SDL_SetHint(SDL_HINT_AUDIO_DRIVER, "alsa");
        if (!SDL_InitSubSystem(SDL_INIT_AUDIO))
            return false;
        ownsAudio = true;
        device = SDL_OpenAudioDevice(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, nullptr);
        return device != 0;
    }

    bool start() {
        if (!connectDevice())
            return false;
        applyVolume();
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
        return true;
    }

    bool openTrack() {
        SF_INFO info{};
        // The boot clip includes the reference's initial silence and particle cue.
        track = open(startupPlaying ? "boot.flac" : "music.mp3", info);
        if (!track || info.channels < 1 || info.channels > 2)
            return false;
        if (startupPlaying) {
            const auto position = sf_count_t(bootClock.elapsed()) * info.samplerate / 1000;
            if (position >= info.frames || sf_seek(track, position, SEEK_SET) < 0)
                return false;
        }

        music = stream(info, startupPlaying ? 3.4f : 0.25f);
        if (!music)
            return false;
        channels = info.channels;
        emit playingChanged();
        return true;
    }

    void pump() {
        if (!device && !start()) {
            close();
            if (++attempts < 8)
                timer.start(400);
            return;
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
            auto frames = sf_readf_float(track, buffer.data(), buffer.size() / channels);
            if (frames == 0 && startupPlaying) {
                SDL_FlushAudioStream(music);
                timer.stop();
                return;
            }
            if (frames == 0 && sf_seek(track, 0, SEEK_SET) == 0)
                frames = sf_readf_float(track, buffer.data(), buffer.size() / channels);
            const int bytes = int(frames * channels * sizeof(float));
            if (frames <= 0 || !SDL_PutAudioStreamData(music, buffer.data(), bytes))
                break;
            queued += bytes;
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
    }

    void close() {
        timer.stop();
        for (auto &effect : effects) {
            SDL_DestroyAudioStream(effect.stream);
            effect.stream = nullptr;
        }
        closeTrack();
        if (device) {
            SDL_CloseAudioDevice(device);
            device = 0;
        }
        if (ownsAudio) {
            SDL_QuitSubSystem(SDL_INIT_AUDIO);
            ownsAudio = false;
        }
    }

    QUrl directory;
    QElapsedTimer bootClock;
    QTimer timer;
    SDL_AudioDeviceID device = 0;
    SDL_AudioStream *music = nullptr;
    SNDFILE *track = nullptr;
    std::array<float, 4096> buffer{};
    // Each cue leaves enough peak headroom to play over the music bed.
    std::array<Effect, 4> effects{{{"move", 4.0f}, {"select", 2.1f}, {"back", 2.1f}, {"dialog", 2.1f}}};
    int channels = 0;
    int attempts = 0;
    bool startupPlaying = false;
    bool active = false;
    bool ownsAudio = false;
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
