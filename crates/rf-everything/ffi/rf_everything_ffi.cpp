#include "rf_everything_ffi.h"

#include "ContentIndex.h"
#include "HeapArena.h"
#include "Logger.h"
#include "PathUtils.h"
#include "SearchEngine.h"
#include "ServiceEngine.h"

#include <unistd.h>
#ifdef __APPLE__
#include <malloc/malloc.h>
#endif
#include <algorithm>
#include <filesystem>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

// No-op HeapArena stubs: embedded iFinder deliberately does not link HeapArena.cpp
// so it never hijacks global ::operator new / ::operator delete from Apple frameworks.
namespace me {
bool installHeapArena(size_t) { return false; }
bool installHeapArenaIn(const std::string&, size_t) { return false; }
void uninstallHeapArena() {}
bool heapArenaActive() { return false; }
HeapArenaStats heapArenaStats() { return {}; }
}  // namespace me

struct RfEverythingEngine {
    std::unique_ptr<ServiceEngine> service;
    std::string scanRoot;
};

namespace {
std::once_flag g_loggerOnce;

void ensureLoggerInitialized(const std::string& logDir) {
    std::call_once(g_loggerOnce, [&]() {
        std::error_code ec;
        std::filesystem::create_directories(logDir, ec);
        me::Logger::instance().init(logDir, me::LogLevel::Warn);
    });
}
}  // namespace

extern "C" {

RfEverythingEngine* rf_me_create(
    const char* scan_root,
    const char* cache_dir,
    const char* log_dir,
    const char* const* excluded_paths,
    size_t excluded_count,
    uint16_t http_port
) {
    if (!cache_dir || !log_dir) {
        return nullptr;
    }

    std::string root = (scan_root && scan_root[0]) ? scan_root : "/";
    std::string cache(cache_dir);
    std::string logs(log_dir);

    std::error_code ec;
    std::filesystem::create_directories(cache, ec);
    ensureLoggerInitialized(logs);

    ServiceConfig cfg;
    cfg.scanRoot = root;
    cfg.cachePath = cache;
    cfg.logPath = logs;
    cfg.httpPort = http_port;
    cfg.lowMemoryMode = true;

    auto wrapper = std::make_unique<RfEverythingEngine>();
    wrapper->scanRoot = root;
    wrapper->service = std::make_unique<ServiceEngine>(cfg);

    // Apply excluded paths BEFORE starting incremental load / full scan
    // so the initial scan never races with an empty exclusion list.
    if (excluded_paths && excluded_count > 0) {
        std::vector<std::string> vec;
        vec.reserve(excluded_count);
        for (size_t i = 0; i < excluded_count; ++i) {
            if (excluded_paths[i] && excluded_paths[i][0]) {
                vec.emplace_back(excluded_paths[i]);
            }
        }
        wrapper->service->setExcludedPaths(vec);
    }

    wrapper->service->startIncremental([](uint32_t, bool) {});
    return wrapper.release();
}

void rf_me_serve(RfEverythingEngine* handle, int fd) {
    try {
        auto* service = handle->service.get();
        HttpServer server;
        server.setPathExcluded([service](const std::string& p) { return service->isExcludedPath(p); });
        server.setHasExcludedPaths([service] { return service->hasExcludedPaths(); });
        server.serveOnce(fd, [service] { return service->safeEngine(); },
                         [service] { return service->safeContentIndex(); });
    } catch (...) {
        ::close(fd);
    }
}

void rf_me_destroy(RfEverythingEngine* handle) {
    if (!handle) return;
    if (handle->service) {
        handle->service->shutdown();
    }
    delete handle;
#ifdef __APPLE__
    // Returning the index to malloc alone leaves large empty regions resident.
    malloc_zone_pressure_relief(nullptr, 0);
#endif
}

void rf_me_set_excluded_paths(
    RfEverythingEngine* handle,
    const char* const* paths,
    size_t count
) {
    if (!handle || !handle->service) return;
    std::vector<std::string> vec;
    vec.reserve(count);
    for (size_t i = 0; i < count; ++i) {
        if (paths && paths[i] && paths[i][0]) {
            vec.emplace_back(paths[i]);
        }
    }
    handle->service->setExcludedPaths(vec);
}

void rf_me_rescan(RfEverythingEngine* handle, const char* dir) {
    if (!handle || !handle->service) return;
    std::string target = (dir && dir[0]) ? dir : handle->scanRoot;
    if (target == "/" || target == handle->scanRoot) {
        handle->service->startFullScan([](uint32_t, bool) {});
    } else {
        handle->service->rescanSubtree(target);
    }
}

void rf_me_rebuild_content(RfEverythingEngine* handle) {
    if (!handle || !handle->service) return;
    handle->service->rebuildContentIndex();
}

void rf_me_compact(RfEverythingEngine* handle) {
    if (!handle || !handle->service) return;
    handle->service->compactIndex();
}

void rf_me_status(RfEverythingEngine* handle, RfMeStatus* out) {
    if (!out) return;
    *out = RfMeStatus{};
    if (!handle || !handle->service) return;

    out->total_records = handle->service->recordCount();
    out->live_records = handle->service->liveRecordCount();
    if (auto ci = handle->service->safeContentIndex()) {
        out->content_indexed = ci->indexedFileCount();
    }
    out->is_scanning = handle->service->isScanning();
    out->is_monitoring = handle->service->isMonitoring();
    out->is_syncing = handle->service->isSyncing();
}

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
) {
    if (!handle || !handle->service || !query || !cb) return -1;
    auto engine = handle->service->safeEngine();
    if (!engine) return -1;

    std::string q(query);
    if (q.empty()) return 0;

    uint32_t clamped = std::clamp<uint32_t>(limit, 1, 50000);
    bool hasExcl = handle->service->hasExcludedPaths();
    QueryTimingInfo timing;
    // In low-memory mode trigram indices are omitted; NEON SIMD linear scan runs in <5ms.
    bool trigram = use_trigram && !engine->isLowMemoryMode();
    SearchEngine::QueryOptions options;
    options.cancelled = [=] { return cancelled(filter_ctx); };
    options.accept = [=](const std::string& name, const std::string& dir) {
        auto path = SearchEngine::makeFullPath(dir, name);
        return (!hasExcl || !handle->service->isExcludedPath(path)) && accept(filter_ctx, name.c_str(), path.c_str());
    };
    auto indices = engine->query(q, clamped, trigram, timing, 0, &options);

    int32_t emitted = 0;
    engine->forEachRecordWithPath(
        indices,
        [&](uint32_t /*idx*/, const FileRecord& r, const std::string& dirPath) {
            if (cancelled(filter_ctx)) return;
            std::string fullPath = SearchEngine::makeFullPath(dirPath, r.name);
            if (hasExcl && handle->service->isExcludedPath(fullPath)) return;
            cb(
                ctx,
                r.name.c_str(),
                fullPath.c_str(),
                static_cast<uint8_t>(r.type),
                r.size,
                static_cast<int64_t>(r.modTime),
                nullptr
            );
            ++emitted;
        }
    );
    return emitted;
}

int32_t rf_me_search_content(
    RfEverythingEngine* handle,
    const char* query,
    uint32_t limit,
    RfMeHitCb cb,
    void* ctx
) {
    if (!handle || !handle->service || !query || !cb) return -1;
    auto engine = handle->service->safeEngine();
    auto ci = handle->service->safeContentIndex();
    if (!engine || !ci) return -1;

    std::string q(query);
    if (q.empty()) return 0;

    uint32_t clamped = std::clamp<uint32_t>(limit, 1, 5000);
    bool hasExcl = handle->service->hasExcludedPaths();
    auto matches = ci->query(q, hasExcl ? 0 : clamped);

    int32_t emitted = 0;
    for (const auto& m : matches) {
        if (static_cast<uint32_t>(emitted) >= clamped) break;
        FileRecord rec = engine->getRecord(m.fileIndex);
        if (rec.type == 0) continue;
        std::string dirPath = engine->resolveRecordPath(m.fileIndex);
        std::string fullPath = SearchEngine::makeFullPath(dirPath, rec.name);
        if (hasExcl && handle->service->isExcludedPath(fullPath)) continue;
        cb(
            ctx,
            rec.name.c_str(),
            fullPath.c_str(),
            static_cast<uint8_t>(rec.type),
            rec.size,
            static_cast<int64_t>(rec.modTime),
            m.snippet.c_str()
        );
        ++emitted;
    }
    return emitted;
}

int32_t rf_me_recent(
    RfEverythingEngine* handle,
    uint32_t limit,
    RfMeHitCb cb,
    void* ctx
) {
    if (!handle || !handle->service || !cb) return -1;
    auto engine = handle->service->safeEngine();
    if (!engine) return -1;

    uint32_t clamped = std::clamp<uint32_t>(limit, 1, 2000);
    bool hasExcl = handle->service->hasExcludedPaths();
    auto indices = engine->recentIndices(clamped);

    int32_t emitted = 0;
    engine->forEachRecordWithPath(
        indices,
        [&](uint32_t /*idx*/, const FileRecord& r, const std::string& dirPath) {
            if (static_cast<uint32_t>(emitted) >= clamped) return;
            std::string fullPath = SearchEngine::makeFullPath(dirPath, r.name);
            if (hasExcl && handle->service->isExcludedPath(fullPath)) return;
            cb(
                ctx,
                r.name.c_str(),
                fullPath.c_str(),
                static_cast<uint8_t>(r.type),
                r.size,
                static_cast<int64_t>(r.modTime),
                nullptr
            );
            ++emitted;
        }
    );
    return emitted;
}

}  // extern "C"
