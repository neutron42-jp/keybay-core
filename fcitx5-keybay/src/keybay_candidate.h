#pragma once

#include <fcitx/candidatelist.h>
#include <fcitx/inputcontext.h>
#include <fcitx/text.h>

#include <cstdint>
#include <memory>
#include <string>
#include <vector>

#include "keybay_core.h"

namespace fcitx {

class KeybayState;

class KeybayCandidateWord : public CandidateWord {
public:
    KeybayCandidateWord(uint32_t global_index, bool has_id, int32_t id,
                        std::string text, const char *comment,
                        KeybayState *owner);

    void select(InputContext *ic) const override;

private:
    uint32_t global_index_;
    bool has_id_;
    int32_t id_;
    KeybayState *owner_;
};

class KeybayCandidateList : public CommonCandidateList {
public:
    KeybayCandidateList(const KeybayCandidateListRender &render,
                        KeybayState *owner);

    CandidateLayoutHint layoutHint() const override { return layout_hint_; }

private:
    CandidateLayoutHint layout_hint_;
};

/// Server-paged candidate list (used by Mozc `CandidateWindow`, where paging
/// and candidate ID selection are executed on `mozc_server`).
class KeybayPagedCandidateList final : public CandidateList,
                                       public PageableCandidateList {
public:
    KeybayPagedCandidateList(const KeybayCandidateListRender &render,
                             KeybayState *owner);

    const Text &label(int idx) const override;
    const CandidateWord &candidate(int idx) const override;
    int size() const override { return static_cast<int>(words_.size()); }
    int cursorIndex() const override { return cursor_index_; }
    CandidateLayoutHint layoutHint() const override { return layout_hint_; }

    bool hasPrev() const override { return has_prev_; }
    bool hasNext() const override { return has_next_; }
    void prev() override;
    void next() override;
    bool usedNextBefore() const override { return true; }

private:
    KeybayState *owner_;
    std::vector<Text> labels_;
    std::vector<std::unique_ptr<CandidateWord>> words_;
    int cursor_index_ = -1;
    CandidateLayoutHint layout_hint_ = CandidateLayoutHint::Vertical;
    bool has_prev_ = false;
    bool has_next_ = false;
};

} // namespace fcitx
