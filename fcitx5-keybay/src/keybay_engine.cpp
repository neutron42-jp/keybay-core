#include "keybay_engine.h"

namespace fcitx {

KeybayEngine::KeybayEngine(Instance *instance)
    : instance_(instance),
      factory_([this](InputContext &ic) {
          uint64_t sid = next_session_id_.fetch_add(1, std::memory_order_relaxed);
          {
              std::lock_guard<std::mutex> lock(sessions_mu_);
              sessions_.emplace(sid, ic.watch());
          }
          return new KeybayState(this, &ic, sid);
      }) {
    dispatcher_.attach(&instance_->eventLoop());
    core_ = keybay_engine_new(nullptr, &KeybayEngine::wakeupBridge, this);
    instance_->inputContextManager().registerProperty("keybayState", &factory_);
}

KeybayEngine::~KeybayEngine() {
    dispatcher_.detach();
    if (core_) {
        keybay_engine_free(core_);
        core_ = nullptr;
    }
}

void KeybayEngine::unregisterSession(uint64_t session_id) {
    std::lock_guard<std::mutex> lock(sessions_mu_);
    sessions_.erase(session_id);
}

void KeybayEngine::wakeupBridge(uint64_t session_id, void *user_data) {
    auto *self = static_cast<KeybayEngine *>(user_data);
    if (self) {
        self->onWakeupFromCore(session_id);
    }
}

void KeybayEngine::onWakeupFromCore(uint64_t session_id) {
    TrackableObjectReference<InputContext> ref;
    {
        std::lock_guard<std::mutex> lock(sessions_mu_);
        auto it = sessions_.find(session_id);
        if (it == sessions_.end()) {
            return;
        }
        ref = it->second;
    }
    if (!ref.isValid()) {
        return;
    }
    dispatcher_.scheduleWithContext(ref, [this, ref]() {
        if (auto *ic = ref.get()) {
            ic->propertyFor(&factory_)->applyPendingSnapshot();
        }
    });
}

void KeybayEngine::keyEvent(const InputMethodEntry & /*entry*/,
                            KeyEvent &keyEvent) {
    auto *ic = keyEvent.inputContext();
    ic->propertyFor(&factory_)->keyEvent(keyEvent);
}

void KeybayEngine::activate(const InputMethodEntry & /*entry*/,
                            InputContextEvent &event) {
    event.inputContext()->propertyFor(&factory_)->activate();
}

void KeybayEngine::deactivate(const InputMethodEntry & /*entry*/,
                              InputContextEvent &event) {
    event.inputContext()->propertyFor(&factory_)->deactivate();
}

void KeybayEngine::reset(const InputMethodEntry & /*entry*/,
                         InputContextEvent &event) {
    event.inputContext()->propertyFor(&factory_)->reset();
}

FCITX_ADDON_FACTORY(KeybayEngineFactory);

} // namespace fcitx
