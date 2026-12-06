#pragma once

#include <fcitx-utils/eventloopinterface.h>
#include <fcitx/event.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputcontextproperty.h>

#include <cstdint>
#include <memory>

#include "keybay_core.h"

namespace fcitx {

class KeybayEngine;

class KeybayState : public InputContextProperty {
public:
    KeybayState(KeybayEngine *engine, InputContext *ic, uint64_t session_id);
    ~KeybayState() override;

    void keyEvent(KeyEvent &event);
    void reset();
    void activate();
    void deactivate();
    void selectCandidateByIndex(uint32_t global_index);
    void selectCandidateById(int32_t cand_id);
    void pageCandidates(bool prev);
    void applyPendingSnapshot();

    uint64_t sessionId() const { return session_id_; }

private:
    void syncSurroundingText();
    void applySnapshot(KeybayRenderSnapshot *snap);
    void clearTransientAux();
    void scheduleTransientAuxClear(uint32_t timeout_ms);

    KeybayEngine *engine_;
    InputContext *ic_;
    uint64_t session_id_;
    KeybaySessionHandle *session_ = nullptr;
    std::unique_ptr<EventSourceTime> mode_popup_timer_;
    bool transient_aux_visible_ = false;
    bool backspace_consumed_in_hold_ = false;
    uint64_t mode_popup_seq_ = 0;
};

} // namespace fcitx
