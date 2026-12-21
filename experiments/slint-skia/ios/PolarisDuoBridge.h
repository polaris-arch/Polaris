#ifndef POLARIS_DUO_BRIDGE_H
#define POLARIS_DUO_BRIDGE_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
typedef void (*PolarisDuoCallback)(uintptr_t);
uintptr_t polaris_duo_create(uintptr_t view, const uint8_t *label, size_t len,
                            uintptr_t context, PolarisDuoCallback release, PolarisDuoCallback details);
bool polaris_duo_geometry(uintptr_t handle, uint64_t epoch, float width, float height, float scale,
                          float top, float right, float bottom, float left);
/* 0 unavailable; 1 submitted (not displayed); 2 occluded; 3 timeout; 4 skipped; 5 error. */
uint8_t polaris_duo_frame(uintptr_t handle, uint64_t epoch);
bool polaris_duo_touch(uintptr_t handle, uint64_t epoch, uint8_t phase, float x, float y);
bool polaris_duo_deactivate(uintptr_t handle, uint64_t epoch);
void polaris_duo_destroy(uintptr_t handle);
#endif
