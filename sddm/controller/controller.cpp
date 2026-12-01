#include <QTimer>
#include <QQmlExtensionPlugin>
#include <qqml.h>
#include <SDL3/SDL.h>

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

class ControllerPlugin : public QQmlExtensionPlugin {
    Q_OBJECT
    Q_PLUGIN_METADATA(IID QQmlExtensionInterface_iid)
public:
    using QQmlExtensionPlugin::QQmlExtensionPlugin;
    void registerTypes(const char *uri) override {
        qmlRegisterType<Controller>(uri, 1, 0, "Controller");
    }
};

#include "controller.moc"
