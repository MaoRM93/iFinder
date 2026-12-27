#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct RfEverythingEngine RfEverythingEngine;

typedef struct RfMeStatus {
    uint64_t total_records;
    uint64_t live_records;
    uint64_t content_indexed;
    bool is_scanning;
    bool is_monitoring;
    bool is_syncing;
} RfMeStatus;

// kind follows MacEverything FileRecord: 1 = file, 2 = directory.
typedef void (*RfMeHitCb)(
    void* ctx,
    const char* name,
    const char* full_path,
    uint8_t kind,
    uint64_t size,
    int64_t mod_time_sec,
    const char* snippet
);

RfEverythingEngine* rf_me_create(
    const char* scan_root,
    const char* cache_dir,
    const char* log_dir,
    const char* const* excluded_paths,
    size_t excluded_count,
    uint16_t http_port
);

void rf_me_serve(RfEverythingEngine* handle, int fd);
void rf_me_destroy(RfEverythingEngine* handle);

void rf_me_set_excluded_paths(
    RfEverythingEngine* handle,
    const char* const* paths,
    size_t count
);

void rf_me_rescan(RfEverythingEngine* handle, const char* dir);
void rf_me_rebuild_content(RfEverythingEngine* handle);
void rf_me_compact(RfEverythingEngine* handle);

void rf_me_status(RfEverythingEngine* handle, RfMeStatus* out);

int32_t rf_me_search(
    RfEverythingEngine* handle,
    const char* query,
    uint32_t limit,
    bool use_trigram,
    bool (*cancelled)(const void*),
    bool (*accept)(const void*, const char*, const char*),
    const void* filter_ctx,
    RfMeHitCb cb,
    void* ctx
);

int32_t rf_me_search_content(
    RfEverythingEngine* handle,
    const char* query,
    uint32_t limit,
    bool (*cancelled)(const void*),
    bool (*accept)(void*, const char*),
    void* filter_ctx,
    RfMeHitCb cb,
    void* ctx
);

int32_t rf_me_recent(
    RfEverythingEngine* handle,
    uint32_t limit,
    RfMeHitCb cb,
    void* ctx
);

#ifdef __cplusplus
}
#endif
