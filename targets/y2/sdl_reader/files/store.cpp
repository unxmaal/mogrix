/* Part of the mogrix port of SDL Reader; AGPL-3.0. See store.h.

   Each book has a small file in places/, named by a sum of what the book is
   known by, which it also holds:

       name
       size
       mark, how far down, sum of the look, number of chapters
       pages of each chapter */
#include "store.h"

#include "path_utils.h"

#include <condition_variable>
#include <cstdio>
#include <fcntl.h>
#include <fstream>
#include <locale>
#include <map>
#include <mutex>
#include <sstream>
#include <thread>
#include <unistd.h>

bool writeFile(const std::string& path, const std::string& text)
{
    const std::string fresh = path + ".new";
    const int fd = open(fresh.c_str(), O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
    bool good = fd >= 0;

    for (size_t done = 0; good && done < text.size();)
    {
        const ssize_t wrote = write(fd, text.data() + done, text.size() - done);
        good = wrote > 0;
        done += good ? static_cast<size_t>(wrote) : 0;
    }
    good = good && fsync(fd) == 0;
    if (fd >= 0)
        close(fd);
    if (good && rename(fresh.c_str(), path.c_str()) == 0)
        return true;
    unlink(fresh.c_str());
    return false;
}

namespace
{
/* What waits to be written, and what was last. Neither they nor the thread
   ever end, as the program leaves with _exit. */
struct Writer
{
    std::mutex lock;
    std::condition_variable changed;
    std::map<std::string, std::string> waiting, last;
    bool writing = false;

    Writer() { std::thread([this] { run(); }).detach(); }

    void run()
    {
        std::unique_lock<std::mutex> held(lock);
        for (;;)
        {
            changed.wait(held, [this] { return !waiting.empty(); });
            const auto next = waiting.extract(waiting.begin());
            writing = true;
            held.unlock();
            const bool good = writeFile(next.key(), next.mapped());
            if (!good)
                fprintf(stderr, "can't write %s\n", next.key().c_str());
            held.lock();
            writing = false;
            if (!good)
                last.erase(next.key());
            changed.notify_all();
        }
    }
};

Writer& writer()
{
    static Writer& it = *new Writer;
    return it;
}
} // namespace

void writeLater(const std::string& path, const std::string& text)
{
    Writer& to = writer();
    std::lock_guard<std::mutex> held(to.lock);
    const auto last = to.last.find(path);
    if (last != to.last.end() && last->second == text)
        return;
    to.last[path] = to.waiting[path] = text;
    to.changed.notify_all();
}

void finishWriting()
{
    Writer& to = writer();
    std::unique_lock<std::mutex> held(to.lock);
    to.changed.wait(held, [&to] { return to.waiting.empty() && !to.writing; });
}

namespace
{
std::filesystem::path placePath(const std::string& name, int64_t size)
{
    uint64_t hash = 14695981039346656037u;
    char text[17];
    for (unsigned char c : name + '\n' + std::to_string(size))
        hash = (hash ^ c) * 1099511628211u;
    snprintf(text, sizeof(text), "%016llx", static_cast<unsigned long long>(hash));
    return getStateDirectory() / "places" / text;
}

std::string oneLine(std::string name)
{
    for (char& c : name)
        c = c == '\n' ? ' ' : c;
    return name;
}
} // namespace

Place loadPlace(const std::string& name, int64_t size)
{
    std::ifstream file(placePath(name, size));
    std::string itsName;
    int64_t itsSize = -1;
    size_t chapters = 0;
    Place place;

    file.imbue(std::locale::classic());
    std::getline(file, itsName);
    file >> itsSize >> place.mark >> place.down >> place.countedFor >> chapters;
    if (!file || itsName != oneLine(name) || itsSize != size || chapters > 100000)
        return Place();
    place.pages.resize(chapters);
    for (int& pages : place.pages)
    {
        file >> pages;
        if (!file || pages < 1)
        {
            place.pages.clear();
            break;
        }
    }
    return place;
}

void savePlace(const std::string& name, int64_t size, const Place& place)
{
    const std::filesystem::path path = placePath(name, size);
    std::error_code ignored;
    std::ostringstream text;

    std::filesystem::create_directories(path.parent_path(), ignored);
    text.imbue(std::locale::classic());
    text << oneLine(name) << '\n' << size << '\n'
         << place.mark << ' ' << place.down << ' ' << place.countedFor << ' '
         << place.pages.size() << '\n';
    for (int pages : place.pages)
        text << pages << ' ';
    text << '\n';
    writeLater(path.string(), text.str());
}
