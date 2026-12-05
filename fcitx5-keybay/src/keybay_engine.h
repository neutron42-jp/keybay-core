#pragma once

#include <fcitx-utils/eventdispatcher.h>
#include <fcitx-utils/trackableobject.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addonmanager.h>
#include <fcitx/inputcontextproperty.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/instance.h>

#include <atomic>
#include <cstdint>
#include <mutex>
#include <unordered_map>

#include "keybay_config.h"
#include "keybay_core.h"
#include "keybay_state.h"

namespace fcitx {

class KeybayEngine : public InputMethodEngineV2 {
public:
    explicit KeybayEngine(Instance *instance);
    ~KeybayEngine() override;

    void keyEvent(const InputMethodEntry &entry, KeyEvent &keyEvent) override;
    void activate(const InputMethodEntry &entry,
                  InputContextEvent &event) override;
    void deactivate(const InputMethodEntry &entry,
                    InputContextEvent &event) override;
    void reset(const InputMethodEntry &entry,
               InputContextEvent &event) override;

    const Configuration *getConfig() const override { return &config_; }

    Instance *instance() const { return instance_; }
    KeybayEngineHandle *coreHandle() const { return core_; }
    void unregisterSession(uint64_t session_id);
    void onWakeupFromCore(uint64_t session_id);

private:
    static void wakeupBridge(uint64_t session_id, void *user_data);

    Instance *instance_;
    KeybayEngineConfig config_;
    EventDispatcher dispatcher_;
    KeybayEngineHandle *core_ = nullptr;
    std::atomic<uint64_t> next_session_id_{1};
    std::mutex sessions_mu_;
    std::unordered_map<uint64_t, TrackableObjectReference<InputContext>>
        sessions_;
    FactoryFor<KeybayState> factory_;
};

class KeybayEngineFactory : public AddonFactory {
public:
    AddonInstance *create(AddonManager *manager) override {
        return new KeybayEngine(manager->instance());
    }
};

} // namespace fcitx
