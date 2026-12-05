#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct KeybayEngineHandle KeybayEngineHandle;
typedef struct KeybaySessionHandle KeybaySessionHandle;

typedef void (*KeybayWakeupFn)(uint64_t session_id, void *user_data);

typedef struct {
    uint32_t keysym;
    uint32_t keycode;
    bool shift;
    bool ctrl;
    bool alt;
    bool super_key;
    bool is_release;
    bool is_repeat;
    uint64_t timestamp_ms;
    const char *utf8;
} KeybayKeyEvent;

typedef struct {
    char *text;
    bool highlight;
    bool underline;
} KeybayStyledSpan;

typedef struct {
    bool present;
    KeybayStyledSpan *spans;
    size_t span_count;
    size_t cursor_byte;
} KeybayPreeditRender;

typedef struct {
    char *text;
    char *comment;
    bool has_id;
    int32_t id;
} KeybayCandidateItem;

typedef enum {
    KEYBAY_LAYOUT_NOT_SET = 0,
    KEYBAY_LAYOUT_VERTICAL = 1,
    KEYBAY_LAYOUT_HORIZONTAL = 2,
} KeybayLayoutHint;

typedef struct {
    bool present;
    KeybayCandidateItem *items;
    size_t item_count;
    bool has_cursor;
    size_t cursor_index;
    uint32_t page_size;
    KeybayLayoutHint layout_hint;
    char **selection_labels;
    size_t label_count;
    bool has_total_count;
    uint32_t total_count;
    uint32_t page_offset;
    bool has_prev;
    bool has_next;
} KeybayCandidateListRender;

typedef struct {
    bool present;
    int32_t offset;
    uint32_t length;
} KeybayDeletionRange;

typedef struct {
    bool consumed;
    uint64_t epoch;
    char *commit_text;
    KeybayDeletionRange deletion_range;
    KeybayPreeditRender client_preedit;
    KeybayPreeditRender popup_preedit;
    char *aux_up;
    char *aux_down;
    uint32_t aux_auto_hide_ms;
    KeybayCandidateListRender candidates;
    void *_internal;
} KeybayRenderSnapshot;

KeybayEngineHandle *keybay_engine_new(const char *config_dir,
                                      KeybayWakeupFn wakeup_cb,
                                      void *user_data);
void keybay_engine_free(KeybayEngineHandle *engine);

KeybaySessionHandle *keybay_session_new(KeybayEngineHandle *engine,
                                        uint64_t session_id);
void keybay_session_free(KeybaySessionHandle *session);

KeybayRenderSnapshot *keybay_session_key_event(KeybaySessionHandle *session,
                                               const KeybayKeyEvent *ev);
KeybayRenderSnapshot *keybay_session_select_candidate(KeybaySessionHandle *session,
                                                      uint32_t global_index);
KeybayRenderSnapshot *keybay_session_select_candidate_id(KeybaySessionHandle *session,
                                                         int32_t cand_id);
KeybayRenderSnapshot *keybay_session_page(KeybaySessionHandle *session, bool prev);
KeybayRenderSnapshot *keybay_session_reset(KeybaySessionHandle *session);
KeybayRenderSnapshot *keybay_session_poll_snapshot(KeybaySessionHandle *session);
void keybay_session_set_surrounding(KeybaySessionHandle *session,
                                    const char *text,
                                    uint32_t cursor,
                                    uint32_t anchor);
void keybay_snapshot_free(KeybayRenderSnapshot *snap);

#ifdef __cplusplus
}
#endif
