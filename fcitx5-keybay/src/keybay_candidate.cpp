#include "keybay_candidate.h"

#include <algorithm>
#include <stdexcept>

#include "keybay_state.h"

namespace fcitx {

namespace {
CandidateLayoutHint toFcitxLayoutHint(KeybayLayoutHint hint) {
    switch (hint) {
    case KEYBAY_LAYOUT_VERTICAL:
        return CandidateLayoutHint::Vertical;
    case KEYBAY_LAYOUT_HORIZONTAL:
        return CandidateLayoutHint::Horizontal;
    case KEYBAY_LAYOUT_NOT_SET:
    default:
        return CandidateLayoutHint::NotSet;
    }
}
} // namespace

KeybayCandidateWord::KeybayCandidateWord(uint32_t global_index, bool has_id,
                                         int32_t id, std::string text,
                                         const char *comment,
                                         KeybayState *owner)
    : CandidateWord(Text(std::move(text))),
      global_index_(global_index),
      has_id_(has_id),
      id_(id),
      owner_(owner) {
    if (comment && comment[0] != '\0') {
        setComment(Text(std::string(comment)));
    }
}

void KeybayCandidateWord::select(InputContext * /*ic*/) const {
    if (!owner_) {
        return;
    }
    if (has_id_) {
        owner_->selectCandidateById(id_);
    } else {
        owner_->selectCandidateByIndex(global_index_);
    }
}

KeybayCandidateList::KeybayCandidateList(
    const KeybayCandidateListRender &render, KeybayState *owner)
    : layout_hint_(toFcitxLayoutHint(render.layout_hint)) {
    const int page_size =
        (render.page_size > 0 && render.page_size <= 20)
            ? static_cast<int>(render.page_size)
            : 9;
    setLayoutHint(layout_hint_);
    setPageSize(page_size);
    setCursorPositionAfterPaging(CursorPositionAfterPaging::SameAsLast);

    const bool has_valid_cursor = render.has_cursor && render.item_count > 0 &&
                                  render.cursor_index < render.item_count;
    const size_t active_cursor = has_valid_cursor ? render.cursor_index : 0;
    const size_t page_start =
        (active_cursor / static_cast<size_t>(page_size)) *
        static_cast<size_t>(page_size);

    std::vector<std::string> labels;
    if (page_start < render.label_count) {
        const size_t end = std::min(
            render.label_count, page_start + static_cast<size_t>(page_size));
        labels.reserve(end - page_start);
        for (size_t i = page_start; i < end; ++i) {
            labels.emplace_back(render.selection_labels[i]
                                    ? render.selection_labels[i]
                                    : "");
        }
    }
    setLabels(labels);

    for (size_t i = 0; i < render.item_count; ++i) {
        const auto &item = render.items[i];
        append<KeybayCandidateWord>(
            static_cast<uint32_t>(i), item.has_id, item.id,
            item.text ? std::string(item.text) : std::string(), item.comment,
            owner);
    }

    if (has_valid_cursor) {
        setPage(static_cast<int>(render.cursor_index) / page_size);
        setGlobalCursorIndex(static_cast<int>(render.cursor_index));
    } else {
        setPage(0);
        setGlobalCursorIndex(-1);
    }
}

KeybayPagedCandidateList::KeybayPagedCandidateList(
    const KeybayCandidateListRender &render, KeybayState *owner)
    : owner_(owner),
      layout_hint_(toFcitxLayoutHint(render.layout_hint)),
      has_prev_(render.has_prev),
      has_next_(render.has_next) {
    setPageable(this);
    if (render.has_cursor && render.item_count > 0 &&
        render.cursor_index < render.item_count) {
        cursor_index_ = static_cast<int>(render.cursor_index);
    }

    labels_.reserve(render.item_count);
    words_.reserve(render.item_count);

    for (size_t i = 0; i < render.item_count; ++i) {
        if (i < render.label_count && render.selection_labels[i]) {
            labels_.emplace_back(std::string(render.selection_labels[i]));
        } else {
            labels_.emplace_back();
        }
        const auto &item = render.items[i];
        words_.emplace_back(std::make_unique<KeybayCandidateWord>(
            render.page_offset + static_cast<uint32_t>(i), item.has_id,
            item.id, item.text ? std::string(item.text) : std::string(),
            item.comment, owner));
    }
}

const Text &KeybayPagedCandidateList::label(int idx) const {
    if (idx < 0 || idx >= size()) {
        throw std::invalid_argument("invalid candidate label index");
    }
    return labels_[static_cast<size_t>(idx)];
}

const CandidateWord &KeybayPagedCandidateList::candidate(int idx) const {
    if (idx < 0 || idx >= size()) {
        throw std::invalid_argument("invalid candidate word index");
    }
    return *words_[static_cast<size_t>(idx)];
}

void KeybayPagedCandidateList::prev() {
    if (owner_) {
        owner_->pageCandidates(true);
    }
}

void KeybayPagedCandidateList::next() {
    if (owner_) {
        owner_->pageCandidates(false);
    }
}

} // namespace fcitx
