#include "SearchEngine.h"
#include <cassert>
#include <iostream>

int main() {
    SearchEngine engine;
    engine.setLowMemoryMode(true);
    std::vector<FileRecord> records;
    for (int i = 0; i < 250000; ++i) {
        records.push_back({"report" + std::to_string(i), "/outside", 1, 1, 1});
    }
    records.push_back({"report-final.txt", "/inside", 1, 1, 1});
    engine.loadRecords(std::move(records));
    QueryTimingInfo timing{};
    SearchEngine::QueryOptions options;
    options.cancelled = [] { return false; };
    options.accept = [](const std::string&, const std::string& dir) { return dir == "/inside"; };
    auto hits = engine.query("report", 1, false, timing, 0, &options);
    assert(hits.size() == 1 && hits[0] == 250000);
    options.cancelled = [] { return true; };
    assert(engine.query("report", 1, false, timing, 0, &options).empty());
    std::cout << "scoped query and cancellation passed\n";
}
