// Original Wails v2.17.1 Windows single-instance compatibility for the
// separately linked Rust candidate. No commands are dispatched from
// another process's WM_COPYDATA payload.
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <atomic>
#include <condition_variable>
#include <memory>
#include <mutex>
#include <string>
#include <thread>

namespace {
constexpr ULONG_PTR kWailsCopyData = 1542;
struct Lease {
    std::atomic<bool> alive{false};
    std::thread pump;
    std::mutex lock;
    std::condition_variable signal;
    bool reported{false};
    int outcome{0};
    DWORD thread_id{0};
};

static void notify(Lease* lease,int result) {
    {
        std::lock_guard<std::mutex> lock(lease->lock);
        lease->outcome=result;
        lease->reported=true;
    }
    lease->signal.notify_one();
}

static LRESULT CALLBACK receiver(HWND window, UINT message, WPARAM from, LPARAM raw) {
    if (message==WM_COPYDATA) {
        const auto* header=reinterpret_cast<const COPYDATASTRUCT*>(raw);
        // Windows marshals this header as part of WM_COPYDATA. Do not read,
        // launch, copy or forward the untrusted caller's payload.
        if (header && header->dwData==kWailsCopyData && header->cbData>0 &&
            header->cbData<=64u*1024u && header->lpData!=nullptr) return 0;
        return 0;
    }
    if (message==WM_CLOSE) {
        // Do not allow another process's close message to remove the
        // rendezvous while the profile writer still owns its mutex.
        return 0;
    }
    if (message==WM_DESTROY) {
        PostQuitMessage(0);
        return 0;
    }
    return DefWindowProcW(window,message,from,raw);
}
static void worker(Lease* lease,std::wstring id) {
    HWND hwnd=nullptr;
    HANDLE mutex=nullptr;
    HINSTANCE process=GetModuleHandleW(nullptr);
    std::wstring base=L"wails-app-"+id;
    std::wstring cls=base+L"-sic";
    std::wstring title=base+L"-siw";
    std::wstring name=base+L"sim";
    bool registered=false;

    // Prepare the queue first so retirement cannot miss a quit request.
    MSG message{};
    PeekMessageW(&message,nullptr,WM_USER,WM_USER,PM_NOREMOVE);
    {
        std::lock_guard<std::mutex> hold(lease->lock);
        lease->thread_id=GetCurrentThreadId();
    }

    WNDCLASSEXW descriptor{};
    descriptor.cbSize=sizeof(descriptor);
    descriptor.hInstance=process;
    descriptor.lpfnWndProc=receiver;
    descriptor.lpszClassName=cls.c_str();
    if (!process || FindWindowW(cls.c_str(),title.c_str())) {
        notify(lease,-1);
        return;
    }
    registered=RegisterClassExW(&descriptor)!=0;
    if (!registered) {
        notify(lease,0);
        return;
    }
    // Unlike a message-only child, an invisible top-level HWND is
    // discoverable by the old Go's exact FindWindowW call. Create it
    // BEFORE publishing the shared old mutex: a second Go entry seeing
    // our mutex will already have a receiver to acknowledge it.
    hwnd=CreateWindowExW(WS_EX_TOOLWINDOW|WS_EX_NOACTIVATE,cls.c_str(),title.c_str(),
        WS_POPUP,0,0,0,0,nullptr,nullptr,process,nullptr);
    if (!hwnd || FindWindowW(cls.c_str(),title.c_str())!=hwnd) {
        if(hwnd) DestroyWindow(hwnd);
        UnregisterClassW(cls.c_str(),process);
        notify(lease,0);
        return;
    }
    SetLastError(ERROR_SUCCESS);
    mutex=CreateMutexW(nullptr,FALSE,name.c_str());
    DWORD error=GetLastError();
    if (!mutex || error==ERROR_ALREADY_EXISTS) {
        if(mutex) CloseHandle(mutex);
        DestroyWindow(hwnd);
        UnregisterClassW(cls.c_str(),process);
        notify(lease,error==ERROR_ALREADY_EXISTS ? -1 : 0);
        return;
    }

    lease->alive.store(true,std::memory_order_release);
    notify(lease,1);
    while (GetMessageW(&message,nullptr,0,0)>0) {
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }
    lease->alive.store(false,std::memory_order_release);
    // The Rust owner stops changed writes on loss of health; closing the
    // receiver is necessarily ordered before releasing the old mutex.
    if (IsWindow(hwnd)) DestroyWindow(hwnd);
    CloseHandle(mutex);
    UnregisterClassW(cls.c_str(),process);
}

static bool valid_id(const char* bytes,size_t size) {
    if (!bytes || size<11 || size>100) return false;
    for(size_t n=0;n<size;++n){
        char b=bytes[n];
        if (!((b>='a' && b<='z') || (b>='A' && b<='Z') || (b>='0' && b<='9') ||
              b=='.'||b=='_'||b=='-')) return false;
    }
    return true;
}
}

extern "C" __declspec(dllexport) void* CzlWailsWindowsLeaseOpen(const char* id,size_t size,int* status) noexcept {
    if (!status) return nullptr;
    *status=0;
    if (!valid_id(id,size)) return nullptr;
    try {
        auto lease=std::make_unique<Lease>();
        std::wstring name;
        name.reserve(size);
        for(size_t n=0;n<size;++n) name.push_back(static_cast<wchar_t>(id[n]));
        lease->pump=std::thread(worker,lease.get(),std::move(name));
        {
            std::unique_lock<std::mutex> lock(lease->lock);
            lease->signal.wait(lock,[&lease]{return lease->reported;});
            *status=lease->outcome;
        }
        if(*status!=1) {
            lease->pump.join();
            return nullptr;
        }
        return lease.release();
    } catch (...) {
        return nullptr;
    }
}

extern "C" __declspec(dllexport) int CzlWailsWindowsLeaseAlive(void* opaque) noexcept {
    auto* lease=static_cast<Lease*>(opaque);
    return lease && lease->alive.load(std::memory_order_acquire) ? 1 : 0;
}

extern "C" __declspec(dllexport) void CzlWailsWindowsLeaseClose(void* opaque) noexcept {
    std::unique_ptr<Lease> lease(static_cast<Lease*>(opaque));
    if (!lease) return;
    DWORD thread;
    {
        std::lock_guard<std::mutex> lock(lease->lock);
        thread=lease->thread_id;
    }
    if (thread) PostThreadMessageW(thread,WM_QUIT,0,0);
    if(lease->pump.joinable()) lease->pump.join();
}
#endif

