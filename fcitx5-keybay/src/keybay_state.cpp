#include "keybay_state.h"

#include <fcitx-utils/capabilityflags.h>
#include <fcitx-utils/event.h>
#include <fcitx-utils/key.h>
#include <fcitx-utils/textformatflags.h>
#include <fcitx/inputpanel.h>
#include <fcitx/text.h>

#include <ctime>
#include <memory>
#include <string>

#include "keybay_candidate.h"
#include "keybay_engine.h"

namespace fcitx {

namespace {

Text buildPreeditText(const KeybayPreeditRender &pre) {
    Text out;
    for (size_t i = 0; i < pre.span_count; ++i) {
        const auto &sp = pre.spans[i];
        TextFormatFlags flags = TextFormatFlag::NoFlag;
        if (sp.highlight) {
            flags |= TextFormatFlag::HighLight;
        }
        if (sp.underline) {
            flags |= TextFormatFlag::Underline;
        }
        out.append(sp.text ? std::string(sp.text) : std::string(), flags);
    }
    out.setCursor(static_cast<int>(pre.cursor_byte));
    return out;
}

} // namespace

KeybayState::KeybayState(KeybayEngine *engine, InputContext *ic,
                         uint64_t session_id)
    : engine_(engine), ic_(ic), session_id_(session_id) {
    if (engine_ && engine_->coreHandle()) {
        session_ = keybay_session_new(engine_->coreHandle(), session_id_);
    }
}

KeybayState::~KeybayState() {
    mode_popup_timer_.reset();
    if (engine_) {
        engine_->unregisterSession(session_id_);
    }
    if (session_) {
        keybay_session_free(session_);
        session_ = nullptr;
    }
}

void KeybayState::syncSurroundingText() {
    if (!session_ || !ic_) {
        return;
    }
    if (!ic_->capabilityFlags().test(CapabilityFlag::SurroundingText) ||
        !ic_->surroundingText().isValid()) {
        return;
    }
    const auto &st = ic_->surroundingText();
    keybay_session_set_surrounding(session_, st.text().c_str(), st.cursor(),
                                   st.anchor());
}

void KeybayState::keyEvent(KeyEvent &event) {
    if (!session_) {
        return;
    }
    syncSurroundingText();

    const Key key = event.key();
    const KeyStates states = key.states();
    const std::string utf8 = Key::keySymToUTF8(key.sym());

    KeybayKeyEvent kev{};
    kev.keysym = static_cast<uint32_t>(key.sym());
    kev.keycode = static_cast<uint32_t>(key.code());
    kev.shift = states.test(KeyState::Shift);
    kev.ctrl = states.test(KeyState::Ctrl);
    kev.alt = states.test(KeyState::Alt);
    kev.super_key = states.test(KeyState::Super);
    kev.is_release = event.isRelease();
    kev.is_repeat = false;
    kev.timestamp_ms = static_cast<uint64_t>(event.time());
    kev.utf8 = utf8.c_str();

    KeybayRenderSnapshot *snap = keybay_session_key_event(session_, &kev);
    if (!snap) {
        return;
    }

    constexpr uint32_t kBackSpaceSym = 0xff08;
    const bool is_backspace = (kev.keysym == kBackSpaceSym);
    if (!is_backspace && !event.isRelease() && !event.key().isModifier()) {
        backspace_consumed_in_hold_ = false;
    }

    if (snap->consumed) {
        if (is_backspace && !event.isRelease()) {
            backspace_consumed_in_hold_ = true;
        }
        event.filterAndAccept();
        applySnapshot(snap);
    } else if (is_backspace && backspace_consumed_in_hold_) {
        if (event.isRelease()) {
            backspace_consumed_in_hold_ = false;
            event.filterAndAccept();
        } else {
            // Wayland/X11 apps do not start native repeat when the initial BackSpace
            // press was filtered for preedit deletion; forward explicit press+release
            // taps once composition clears so continued holding deletes committed text.
            event.filterAndAccept();
            ic_->forwardKey(event.rawKey(), false, event.time());
            ic_->forwardKey(event.rawKey(), true, event.time());
        }
    } else {
        if (transient_aux_visible_ && !event.isRelease() &&
            !event.key().isModifier()) {
            clearTransientAux();
        }
        if (snap->deletion_range.present && snap->deletion_range.length > 0) {
            ic_->deleteSurroundingText(snap->deletion_range.offset,
                                       snap->deletion_range.length);
        }
        if (snap->commit_text && snap->commit_text[0] != '\0') {
            ic_->commitString(std::string(snap->commit_text));
        }
    }
    keybay_snapshot_free(snap);
}

void KeybayState::selectCandidateByIndex(uint32_t global_index) {
    if (!session_) {
        return;
    }
    KeybayRenderSnapshot *snap =
        keybay_session_select_candidate(session_, global_index);
    if (snap) {
        applySnapshot(snap);
        keybay_snapshot_free(snap);
    }
}

void KeybayState::selectCandidateById(int32_t cand_id) {
    if (!session_) {
        return;
    }
    KeybayRenderSnapshot *snap =
        keybay_session_select_candidate_id(session_, cand_id);
    if (snap) {
        applySnapshot(snap);
        keybay_snapshot_free(snap);
    }
}

void KeybayState::pageCandidates(bool prev) {
    if (!session_) {
        return;
    }
    KeybayRenderSnapshot *snap = keybay_session_page(session_, prev);
    if (snap) {
        applySnapshot(snap);
        keybay_snapshot_free(snap);
    }
}

void KeybayState::reset() {
    backspace_consumed_in_hold_ = false;
    if (!session_) {
        return;
    }
    KeybayRenderSnapshot *snap = keybay_session_reset(session_);
    if (snap) {
        applySnapshot(snap);
        keybay_snapshot_free(snap);
    } else if (ic_) {
        mode_popup_timer_.reset();
        transient_aux_visible_ = false;
        ++mode_popup_seq_;
        ic_->inputPanel().reset();
        ic_->updatePreedit();
        ic_->updateUserInterface(UserInterfaceComponent::InputPanel);
    }
}

void KeybayState::activate() {
    if (ic_) {
        ic_->updatePreedit();
        ic_->updateUserInterface(UserInterfaceComponent::InputPanel);
    }
}

void KeybayState::deactivate() {
    reset();
}

void KeybayState::applyPendingSnapshot() {
    if (!session_) {
        return;
    }
    KeybayRenderSnapshot *snap = keybay_session_poll_snapshot(session_);
    if (snap) {
        applySnapshot(snap);
        keybay_snapshot_free(snap);
    }
}

void KeybayState::clearTransientAux() {
    mode_popup_timer_.reset();
    if (!transient_aux_visible_) {
        return;
    }
    transient_aux_visible_ = false;
    ++mode_popup_seq_;
    if (ic_) {
        ic_->inputPanel().setAuxUp(Text());
        ic_->updateUserInterface(UserInterfaceComponent::InputPanel);
    }
}

void KeybayState::scheduleTransientAuxClear(uint32_t timeout_ms) {
    if (!engine_ || !engine_->instance() || !ic_ || timeout_ms == 0) {
        return;
    }
    transient_aux_visible_ = true;
    const uint64_t seq = mode_popup_seq_;
    auto ic_ref = ic_->watch();
    const uint64_t target_usec =
        fcitx::now(CLOCK_MONOTONIC) + static_cast<uint64_t>(timeout_ms) * 1000;
    mode_popup_timer_ = engine_->instance()->eventLoop().addTimeEvent(
        CLOCK_MONOTONIC, target_usec, 10000,
        [this, ic_ref, seq](EventSourceTime *, uint64_t) {
            if (mode_popup_seq_ != seq) {
                return false;
            }
            transient_aux_visible_ = false;
            if (auto *ic = ic_ref.get()) {
                ic->inputPanel().setAuxUp(Text());
                ic->updateUserInterface(UserInterfaceComponent::InputPanel);
            }
            return false;
        });
}

void KeybayState::applySnapshot(KeybayRenderSnapshot *snap) {
    if (!ic_ || !snap) {
        return;
    }

    mode_popup_timer_.reset();
    transient_aux_visible_ = false;
    ++mode_popup_seq_;

    if (snap->deletion_range.present && snap->deletion_range.length > 0) {
        ic_->deleteSurroundingText(snap->deletion_range.offset,
                                   snap->deletion_range.length);
    }

    if (snap->commit_text && snap->commit_text[0] != '\0') {
        ic_->commitString(std::string(snap->commit_text));
    }

    auto &panel = ic_->inputPanel();
    panel.reset();

    if (snap->client_preedit.present) {
        panel.setClientPreedit(buildPreeditText(snap->client_preedit));
    } else {
        panel.setClientPreedit(Text());
    }

    if (snap->popup_preedit.present) {
        panel.setPreedit(buildPreeditText(snap->popup_preedit));
    }

    if (snap->aux_up && snap->aux_up[0] != '\0') {
        panel.setAuxUp(Text(std::string(snap->aux_up)));
    }
    if (snap->aux_down && snap->aux_down[0] != '\0') {
        panel.setAuxDown(Text(std::string(snap->aux_down)));
    }

    if (snap->candidates.present && snap->candidates.item_count > 0) {
        const bool server_sliced_page =
            snap->candidates.has_total_count &&
            snap->candidates.total_count > snap->candidates.item_count &&
            snap->candidates.page_size > 0 &&
            snap->candidates.item_count <= snap->candidates.page_size;
        if (server_sliced_page) {
            panel.setCandidateList(std::make_unique<KeybayPagedCandidateList>(
                snap->candidates, this));
        } else {
            panel.setCandidateList(
                std::make_unique<KeybayCandidateList>(snap->candidates, this));
        }
    }

    if (snap->aux_auto_hide_ms > 0 && snap->aux_up && snap->aux_up[0] != '\0') {
        scheduleTransientAuxClear(snap->aux_auto_hide_ms);
    }

    ic_->updatePreedit();
    ic_->updateUserInterface(UserInterfaceComponent::InputPanel);
}

} // namespace fcitx
