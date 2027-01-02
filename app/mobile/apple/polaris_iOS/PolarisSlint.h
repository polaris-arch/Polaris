#ifndef POLARIS_SLINT_H
#define POLARIS_SLINT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __OBJC__
#import <UIKit/UIKit.h>
#endif

#ifdef __cplusplus
extern "C" {
#endif

bool polaris_ios_start(const char *_Nullable sandboxBase);

typedef struct {
    float x;
    float y;
    float width;
    float height;
} PolarisSlintRect;

typedef struct {
    float width;
    float height;
    float scale;
    float text_scale;
    PolarisSlintRect body;
    PolarisSlintRect tabletop_home;
    PolarisSlintRect book_first;
    PolarisSlintRect book_second;
    PolarisSlintRect network_card;
    float top_fade_height;
    float scroll_bottom;
    float safe_bottom;
    int8_t rail_side; // Physical edge after layout direction: -1 left, 0 absent, 1 right.
    bool compact_dock;
    bool inner_portrait;
    bool blur;
    bool folded;
    bool tabletop;
    bool left_to_right;
} PolarisSlintViewport;

typedef struct {
    uint64_t revision;
    uint64_t focus;
    const uint8_t *_Nullable text;
    size_t length;
    size_t start;
    size_t end;
    PolarisSlintRect caret;
    uint8_t kind;
    bool single_line;
} PolarisImeSnapshot;

typedef struct {
    const uint8_t *_Nullable text;
    size_t length;
    size_t start;
    size_t end;
    size_t marked_start;
    size_t marked_end;
    bool marked;
} PolarisImeEdit;

void polaris_ios_surface_focus(uint64_t attachment, bool active);
void polaris_ios_surface_set_reduced_motion(uint64_t attachment, bool reduced);
void polaris_ios_surface_keyboard(uint64_t attachment, PolarisSlintRect rect);
void polaris_ios_ime_poll(uint64_t attachment, uint64_t after, uintptr_t context,
                         void (*_Nonnull receive)(uintptr_t, PolarisImeSnapshot));
bool polaris_ios_ime_edit(uint64_t attachment, uint64_t focus, PolarisImeEdit edit);
void polaris_ios_ime_return(uint64_t attachment, uint64_t focus);
void polaris_ios_ime_dismiss(uint64_t attachment, uint64_t focus);

uint64_t polaris_ios_surface_create(uintptr_t view, void (*_Nonnull release)(uintptr_t),
                                    void (*_Nonnull queue_main)(uintptr_t, void (*_Nonnull)(uintptr_t)),
                                    void (*_Nonnull copy_text)(const uint8_t *_Nonnull, size_t));
void polaris_ios_surface_destroy(uint64_t attachment);
bool polaris_ios_surface_mount(uint64_t attachment, uint64_t epoch, PolarisSlintViewport viewport);
void polaris_ios_surface_retire(uint64_t attachment, uint64_t epoch);
uint8_t polaris_ios_surface_frame(uint64_t attachment, uint64_t epoch, bool node_backdrop);
bool polaris_ios_surface_touch(uint64_t attachment, uint64_t epoch, uint8_t phase, float x, float y, double sampleAge);
bool polaris_ios_surface_hardware_key(uint64_t attachment, uint64_t epoch, uint8_t key);
typedef struct {
    uint64_t id;
    PolarisSlintRect frame;
    uint8_t role;
    uint8_t flags;
    const uint8_t *_Nonnull label;
    size_t label_len;
    const uint8_t *_Nonnull value;
    size_t value_len;
} PolarisSlintElement;
void polaris_ios_surface_accessible_elements(uint64_t attachment, uint64_t epoch, uintptr_t context,
                                            void (*_Nonnull receive)(uintptr_t, PolarisSlintElement));
bool polaris_ios_surface_accessible_action(uint64_t attachment, uint64_t epoch, uint64_t node, uint8_t action);
bool polaris_ios_surface_destination_allowed(uint64_t attachment);
void polaris_ios_surface_navigate(uint64_t attachment, uint8_t page);
void polaris_ios_surface_reselect_destination(uint64_t attachment, uint8_t page);
uint8_t polaris_ios_surface_selected_page(uint64_t attachment);
uint8_t polaris_ios_surface_home_badge(uint64_t attachment);
void polaris_ios_surface_set_activity_paging(uint64_t attachment, bool visible);
bool polaris_ios_surface_set_pending_close(uint64_t attachment, const char * _Nullable ticket);
bool polaris_ios_surface_set_network_card_actions(uint64_t attachment, bool visible);
bool polaris_ios_surface_network_card_open(uint64_t attachment);
// Zero when closed, negative while awaiting layout, otherwise the content height in points.
float polaris_ios_surface_node_sheet_height(uint64_t attachment);
// Delivers the current menu or form header. The form labels are null for menus.
void polaris_ios_surface_node_sheet_header(uint64_t attachment, uintptr_t context,
    void (*_Nonnull receive)(uintptr_t, const char *_Nonnull title, const char *_Nullable cancel,
                             const char *_Nullable save, bool can_close, bool can_save));
void polaris_ios_surface_set_node_sheet(uint64_t attachment, bool hosted, bool native_header,
                                       bool native_form_header);
bool polaris_ios_surface_save_node_sheet(uint64_t attachment);
bool polaris_ios_surface_cancel_node_sheet(uint64_t attachment);
bool polaris_ios_page_menu_available(uint64_t attachment);
bool polaris_ios_surface_set_page_menu(uint64_t attachment, PolarisSlintRect anchor);
bool polaris_ios_surface_toggle_page_tools(uint64_t attachment);
void polaris_ios_home_picker_title(uint64_t attachment, uintptr_t context,
                                void (*_Nonnull receive)(uintptr_t, const char *_Nonnull));
void polaris_ios_page_menu_read(uint64_t attachment, uintptr_t context,
                                void (*_Nonnull receive)(uintptr_t, const char *_Nonnull));
bool polaris_ios_page_menu_perform(uint64_t attachment, const char *_Nonnull action);
bool polaris_ios_surface_has_settings_back(uint64_t attachment);
void polaris_ios_surface_set_settings_back(uint64_t attachment, bool visible);
bool polaris_ios_surface_settings_back(uint64_t attachment);
uint8_t polaris_ios_surface_detail_back_scope(uint64_t attachment);
bool polaris_ios_surface_detail_back(uint64_t attachment, uint8_t scope);
void polaris_ios_surface_set_dark(uint64_t attachment, bool dark);
typedef struct {
    uint8_t theme;
    uint8_t language;
} PolarisSlintAppearance;
PolarisSlintAppearance polaris_ios_surface_appearance(uint64_t attachment);
uint8_t polaris_ios_saved_theme(void);
uint8_t polaris_ios_language(void);
// 0 resign active, 1 prepare foreground, 2 active, 3 did enter background (diagnostics).
void polaris_ios_scene_activity(uint64_t attachment, uint8_t phase);
void polaris_ios_privacy_bind(uint64_t attachment, uintptr_t context,
                              void (*_Nonnull submit)(uintptr_t, bool, const uint8_t *_Nullable, size_t));
void polaris_ios_privacy_present(uint64_t attachment, uint8_t mode, uint8_t biometry, uint8_t feedback);
void polaris_ios_privacy_invalidate(uint64_t attachment);
bool polaris_ios_privacy_locked(void);
bool polaris_ios_privacy_protected(void);
bool polaris_ios_optional_alerts_enabled(void);
void polaris_ios_post_optional_alert(const char *_Nonnull title, const char *_Nonnull body, bool requiresUnlocked);
uint64_t polaris_ios_memory_footprint(uint64_t *_Nonnull peak, uint64_t *_Nonnull resident);
typedef struct {
    uint64_t metal_allocated_bytes;
    bool metal_available;
    uint8_t sheet_phase;
    int32_t sheet_page;
    bool page_container;
    bool page_snapshot;
    bool transition_picture;
    bool exit_picture;
} PolarisRenderMemory;
bool polaris_ios_render_memory(uint64_t attachment, PolarisRenderMemory *_Nonnull reading);
void polaris_ios_privacy_read(uint64_t attachment, uintptr_t context,
                              void (*_Nonnull receiver)(uintptr_t, uint8_t, uint8_t, uint64_t));
void polaris_ios_privacy_touch(uint64_t attachment);
void polaris_ios_privacy_unlock(uint64_t attachment, const uint8_t *_Nullable input, size_t length, bool system,
                                uintptr_t context, void (*_Nonnull receiver)(uintptr_t, uint8_t));
void polaris_ios_native_orientation_root(uintptr_t root);
bool polaris_ios_native_orientation_locked(void);
uintptr_t polaris_ios_native_orientation_mask(void);
void polaris_ios_orientation_preference(int8_t value, uintptr_t context,
                                       void (*_Nonnull receiver)(uintptr_t, bool));
void polaris_ios_app_settings_title(uint8_t language, uintptr_t context,
                                   void (*_Nonnull reply)(uintptr_t, const char *_Nonnull));
void polaris_ios_open_app_settings(uint64_t attachment, uintptr_t context,
                                  void (*_Nonnull reply)(uintptr_t, bool));
void polaris_ios_open_update_store(uint64_t attachment, uint8_t destination, uint64_t appID,
                                   uintptr_t context, void (*_Nonnull reply)(uintptr_t, bool));
void polaris_ios_confirm_vpn_action(uint64_t attachment, const char *_Nonnull title,
                                            const char *_Nonnull message, const char *_Nonnull cancel,
                                            const char *_Nonnull confirm, bool destructive, uintptr_t context,
                                            void (*_Nonnull reply)(uintptr_t, bool));
void polaris_ios_present_document(uint64_t attachment, uint8_t operation, const char *_Nonnull path,
                                  uint64_t maxBytes, uintptr_t context,
                                  void (*_Nonnull receiver)(uintptr_t, uint8_t, const char *_Nullable));
// The caller retains context until done is invoked once.
void polaris_set_routing(const char *_Nonnull mode, void *_Nonnull context,
                         void (*_Nonnull done)(void *_Nonnull, bool));
void polaris_ios_quick_connect(uint64_t attachment, uintptr_t context,
                               void (*_Nonnull receiver)(uintptr_t, bool));

#ifdef __cplusplus
}
#endif

#endif
