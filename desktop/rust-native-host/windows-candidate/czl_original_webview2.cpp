// Candidate-only WebView2 top-document adapter on Tauri's native STA.
// No WebView2 Frame web-message handler is registered. Authenticated
// operations go to the Rust owner on a separate lane.
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <WebView2.h>
#include <wrl.h>
#include <atomic>
#include <condition_variable>
#include <cstdint>
#include <deque>
#include <memory>
#include <mutex>
#include <string>
#include <thread>

using Microsoft::WRL::Callback;
using Microsoft::WRL::ComPtr;

struct CzlWinBlob { uint8_t* data; size_t len; int error; };
extern "C" CzlWinBlob CzlWinOriginalPrepare(uint64_t epoch);
extern "C" int CzlWinOriginalCommit(uint64_t epoch);
extern "C" void CzlWinOriginalRevoke(uint64_t epoch);
extern "C" CzlWinBlob CzlWinOriginalCall(uint64_t epoch,const uint8_t*,size_t,const uint8_t*,size_t);
extern "C" void CzlWinOriginalFree(void*);

namespace {
constexpr wchar_t kOrigin[] = L"https://czl-original.localhost";
constexpr wchar_t kEntry[] = L"https://czl-original.localhost/index.html";
constexpr wchar_t kReplyWindow[] = L"CzlMailRustOriginalReplies";
constexpr UINT kReplyAction = WM_APP + 0x37;
constexpr size_t kPayload = (36u<<20) + 4096u;
constexpr size_t kQueued = 48u<<20;
constexpr size_t kCapacity = 32;
std::atomic<uint64_t> next_epoch{0};

static uint64_t advance_epoch() {
    uint64_t old = next_epoch.load(std::memory_order_relaxed);
    while (old!=UINT64_MAX){
        uint64_t next=old+1;
        if(next_epoch.compare_exchange_weak(old,next,std::memory_order_acq_rel)) return next;
    }
    return 0;
}
static bool same_com(ICoreWebView2* sender,ICoreWebView2* expected) {
    if(!sender||!expected)return false;
    ComPtr<IUnknown> a,b;
    return SUCCEEDED(sender->QueryInterface(IID_PPV_ARGS(&a)))&&
        SUCCEEDED(expected->QueryInterface(IID_PPV_ARGS(&b)))&&a.Get()==b.Get();
}
static bool exact_entry(const wchar_t* s) {
    if(!s)return false;
    return wcscmp(s,kEntry)==0||wcscmp(s,L"https://czl-original.localhost/")==0;
}
struct CoText {
    LPWSTR text=nullptr;
    ~CoText(){ if(text) CoTaskMemFree(text); }
};
struct Blob {
    CzlWinBlob owned{};
    ~Blob(){ if(owned.data) CzlWinOriginalFree(owned.data); }
};
static bool to_utf8(const wchar_t* text,size_t maximum,std::string& output) {
    if(!text)return false;
    size_t chars=wcsnlen_s(text,maximum+1);
    if(chars>maximum||chars>INT_MAX)return false;
    if(!chars){output.clear();return true;}
    int len=WideCharToMultiByte(CP_UTF8,WC_ERR_INVALID_CHARS,text,(int)chars,nullptr,0,nullptr,nullptr);
    if(len<=0||(size_t)len>maximum)return false;
    output.resize((size_t)len);
    return WideCharToMultiByte(CP_UTF8,WC_ERR_INVALID_CHARS,text,(int)chars,output.data(),len,nullptr,nullptr)==len;
}
static bool to_wide(const uint8_t* data,size_t size,size_t maximum,std::wstring& output) {
    if(!data||!size||size>maximum||size>INT_MAX)return false;
    int count=MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,reinterpret_cast<LPCCH>(data),(int)size,nullptr,0);
    if(count<=0)return false;
    output.resize((size_t)count);
    if(MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,reinterpret_cast<LPCCH>(data),(int)size,
                            output.data(),count)!=count)return false;
    return output.find(L'\0')==std::wstring::npos;
}
struct Work { uint64_t epoch;std::string source,packet; };
struct Reply { uint64_t epoch;std::wstring json; };
struct Lane {
    std::mutex monitor;
    std::condition_variable changed;
    std::deque<Work> todo,control;
    std::deque<Reply> replies;
    size_t amount=0;
    bool stopping=false;
    HWND target=nullptr;
};

static void launch_lane(std::shared_ptr<Lane> lane,bool control) {
    std::thread([lane,control](){
        for(;;){
            Work work{};
            {
                std::unique_lock<std::mutex> lock(lane->monitor);
                auto& queue=control?lane->control:lane->todo;
                lane->changed.wait(lock,[&]{return lane->stopping||!queue.empty();});
                if(lane->stopping)return;
                work=std::move(queue.front());
                lane->amount-=work.packet.size()+work.source.size();
                queue.pop_front();
            }
            Blob response{CzlWinOriginalCall(work.epoch,
                reinterpret_cast<const uint8_t*>(work.source.data()),work.source.size(),
                reinterpret_cast<const uint8_t*>(work.packet.data()),work.packet.size())};
            std::wstring result;
            if(!response.owned.error&&to_wide(response.owned.data,response.owned.len,kPayload,result)){
                std::lock_guard<std::mutex> lock(lane->monitor);
                if(!lane->stopping&&lane->target&&lane->replies.size()<kCapacity){
                    lane->replies.push_back(Reply{work.epoch,std::move(result)});
                    PostMessageW(lane->target,kReplyAction,0,0);
                }
            }
        }
    }).detach();
}

struct Owner: std::enable_shared_from_this<Owner> {
    ComPtr<ICoreWebView2> view;
    EventRegistrationToken start{},completed{},received{},fault{},opened{};
    bool start_on=false,complete_on=false,receive_on=false,fault_on=false,open_on=false;
    bool live=false,committed=false,closed=false,navigating=false;
    uint64_t epoch=0,nav=0;
    std::wstring bootstrap_id;
    std::shared_ptr<Lane> lane=std::make_shared<Lane>();
    HWND dispatcher=nullptr;

    explicit Owner(ICoreWebView2* view):view(view) {}

    bool is_document(ICoreWebView2* source) const {
        if(!live||!same_com(source,view.Get()))return false;
        CoText location;
        return SUCCEEDED(view->get_Source(&location.text))&&exact_entry(location.text);
    }
    void revoke_doc() {
        if(live) CzlWinOriginalRevoke(epoch);
        live=false;committed=false;
        std::lock_guard<std::mutex> lock(lane->monitor);
        lane->todo.clear();
        lane->control.clear();
        lane->replies.clear();
        lane->amount=0;
    }
    HRESULT begin(ICoreWebView2NavigationStartingEventArgs* args) {
        CoText uri; UINT64 id=0; BOOL redirected=FALSE;
        if(!live||navigating||FAILED(args->get_Uri(&uri.text))||!exact_entry(uri.text)||
            FAILED(args->get_NavigationId(&id))||FAILED(args->get_IsRedirected(&redirected))||redirected){
            revoke_doc();
            args->put_Cancel(TRUE);
            return S_OK;
        }
        navigating=true;
        nav=id;
        return S_OK;
    }
    HRESULT finish(ICoreWebView2NavigationCompletedEventArgs* args) {
        UINT64 id=0; BOOL success=FALSE;
        if(!live||!navigating||FAILED(args->get_NavigationId(&id))||id!=nav||
            FAILED(args->get_IsSuccess(&success))||!success||!is_document(view.Get())||
            CzlWinOriginalCommit(epoch)!=1){
            revoke_doc();
            return S_OK;
        }
        committed=true;
        return S_OK;
    }
    HRESULT message(ICoreWebView2* sender,ICoreWebView2WebMessageReceivedEventArgs* args) {
        // Microsoft defines this event on ICoreWebView2 as top-level
        // document only. Unlike ICoreWebView2Frame2 this handler cannot be
        // called by a child. Source here is the native event metadata.
        if(!live||!navigating||!same_com(sender,view.Get())) return S_OK;
        CoText source,packet;
        if(FAILED(args->get_Source(&source.text))||!exact_entry(source.text)||
            FAILED(args->get_WebMessageAsJson(&packet.text)))return S_OK;
        Work work{epoch};
        if(!to_utf8(source.text,1024,work.source)||!to_utf8(packet.text,kPayload,work.packet))return S_OK;
        // Tauri/Wry also uses web messages. Only our own distinctly
        // labelled JSON packets go toward the Rust lease/token parser.
        if(work.packet.find("\"czlOriginal\"")==std::string::npos)return S_OK;
        {
            std::lock_guard<std::mutex> lock(lane->monitor);
            size_t extra=work.source.size()+work.packet.size();
            // Scheduling priority is not authorization; the Rust parser
            // still checks the actual trusted document, method and nonce.
            auto method=work.packet.find("\"method\"");
            auto colon=method==std::string::npos ? method : work.packet.find(':',method);
            auto name=colon==std::string::npos ? colon : work.packet.find_first_not_of(" \t\r\n",colon+1);
            bool control=name!=std::string::npos&&
                (work.packet.compare(name,14,"\"CancelSignIn\"")==0 ||
                 work.packet.compare(name,9,"\"SignOut\"")==0 ||
                 work.packet.compare(name,11,"\"SignOutOf\"")==0);
            auto& queue=control?lane->control:lane->todo;
            if(lane->stopping||queue.size()>=(control?8:kCapacity)||extra>kQueued-lane->amount)return S_OK;
            lane->amount+=extra;
            queue.push_back(std::move(work));
        }
        lane->changed.notify_all();
        return S_OK;
    }
    void flush() {
        std::deque<Reply> packets;
        {
            std::lock_guard<std::mutex> lock(lane->monitor);
            packets.swap(lane->replies);
        }
        for(const auto& p:packets){
            if(p.epoch==epoch&&is_document(view.Get()))
                view->PostWebMessageAsJson(p.json.c_str());
        }
    }
    static LRESULT CALLBACK dispatch_window(HWND window,UINT msg,WPARAM a,LPARAM b){
        if(msg==WM_NCCREATE){
            const auto* init=reinterpret_cast<CREATESTRUCTW*>(b);
            SetWindowLongPtrW(window,GWLP_USERDATA,reinterpret_cast<LONG_PTR>(init->lpCreateParams));
        }
        auto* self=reinterpret_cast<Owner*>(GetWindowLongPtrW(window,GWLP_USERDATA));
        if(msg==kReplyAction&&self){self->flush();return 0;}
        return DefWindowProcW(window,msg,a,b);
    }
    HRESULT open() {
        epoch=advance_epoch();
        if(!epoch)return E_FAIL;
        WNDCLASSEXW wc{};
        wc.cbSize=sizeof(wc);wc.hInstance=GetModuleHandleW(nullptr);
        wc.lpfnWndProc=dispatch_window;wc.lpszClassName=kReplyWindow;
        if(!RegisterClassExW(&wc)&&GetLastError()!=ERROR_CLASS_ALREADY_EXISTS)return E_FAIL;
        dispatcher=CreateWindowExW(0,kReplyWindow,kReplyWindow,0,0,0,0,0,HWND_MESSAGE,nullptr,wc.hInstance,this);
        if(!dispatcher)return E_FAIL;
        {
            std::lock_guard<std::mutex> lock(lane->monitor);
            lane->target=dispatcher;
        }
        launch_lane(lane,false);
        launch_lane(lane,true);
        Blob boot{CzlWinOriginalPrepare(epoch)};
        std::wstring script;
        if(boot.owned.error||!to_wide(boot.owned.data,boot.owned.len,64u<<10,script))return E_FAIL;
        live=true;

        auto weak=weak_from_this();
        HRESULT answer=view->add_NavigationStarting(Callback<ICoreWebView2NavigationStartingEventHandler>(
            [weak](ICoreWebView2*,ICoreWebView2NavigationStartingEventArgs* event) {
                if(auto self=weak.lock())return self->begin(event);
                return S_OK;
            }).Get(),&start);
        if(FAILED(answer))return answer;
        start_on=true;
        answer=view->add_NavigationCompleted(Callback<ICoreWebView2NavigationCompletedEventHandler>(
            [weak](ICoreWebView2*,ICoreWebView2NavigationCompletedEventArgs* event) {
                if(auto self=weak.lock())return self->finish(event);
                return S_OK;
            }).Get(),&completed);
        if(FAILED(answer))return answer;
        complete_on=true;
        answer=view->add_WebMessageReceived(Callback<ICoreWebView2WebMessageReceivedEventHandler>(
            [weak](ICoreWebView2* sender,ICoreWebView2WebMessageReceivedEventArgs* event) {
                if(auto self=weak.lock())return self->message(sender,event);
                return S_OK;
            }).Get(),&received);
        if(FAILED(answer))return answer;
        receive_on=true;
        answer=view->add_ProcessFailed(Callback<ICoreWebView2ProcessFailedEventHandler>(
            [weak](ICoreWebView2*,ICoreWebView2ProcessFailedEventArgs*) {
                if(auto self=weak.lock())self->revoke_doc();
                return S_OK;
            }).Get(),&fault);
        if(FAILED(answer))return answer;
        fault_on=true;
        answer=view->add_NewWindowRequested(Callback<ICoreWebView2NewWindowRequestedEventHandler>(
            [](ICoreWebView2*,ICoreWebView2NewWindowRequestedEventArgs* args) { return args->put_Handled(TRUE); }).Get(),&opened);
        if(FAILED(answer))return answer;
        open_on=true;
        // WebView2 guarantees injection on subsequent documents only once
        // this completion handler returns a registered script identifier.
        ComPtr<ICoreWebView2> registering=view;
        return view->AddScriptToExecuteOnDocumentCreated(script.c_str(),
            Callback<ICoreWebView2AddScriptToExecuteOnDocumentCreatedCompletedHandler>(
                [weak,registering](HRESULT status,LPCWSTR id){
                    auto o=weak.lock();
                    if(!o||!o->live||o->closed){
                        if(SUCCEEDED(status)&&id)registering->RemoveScriptToExecuteOnDocumentCreated(id);
                        return S_OK;
                    }
                    if(FAILED(status)||!id){o->revoke_doc();return S_OK;}
                    o->bootstrap_id=id;
                    if(FAILED(o->view->Navigate(kEntry)))o->revoke_doc();
                    return S_OK;
                }).Get());
    }
    void close() {
        if(closed)return;
        closed=true;
        revoke_doc();
        {
            std::lock_guard<std::mutex> lock(lane->monitor);
            lane->stopping=true;
            lane->target=nullptr;
        }
        lane->changed.notify_all();
        if(start_on)view->remove_NavigationStarting(start);
        if(complete_on)view->remove_NavigationCompleted(completed);
        if(receive_on)view->remove_WebMessageReceived(received);
        if(fault_on)view->remove_ProcessFailed(fault);
        if(open_on)view->remove_NewWindowRequested(opened);
        if(!bootstrap_id.empty())view->RemoveScriptToExecuteOnDocumentCreated(bootstrap_id.c_str());
        if(dispatcher){SetWindowLongPtrW(dispatcher,GWLP_USERDATA,0);DestroyWindow(dispatcher);}
    }
};
}

extern "C" __declspec(dllexport) void* CzlWinAttachWebView2(void* native_controller) noexcept {
    if(!native_controller)return nullptr;
    std::shared_ptr<Owner> owner;
    try {
        auto* controller=static_cast<ICoreWebView2Controller*>(native_controller);
        ComPtr<ICoreWebView2> view;
        if(FAILED(controller->get_CoreWebView2(&view))||!view)return nullptr;
        owner=std::make_shared<Owner>(view.Get());
        if(FAILED(owner->open())){owner->close();return nullptr;}
        return new std::shared_ptr<Owner>(owner);
    } catch (...) {
        if(owner)owner->close();
        return nullptr;
    }
}
extern "C" __declspec(dllexport) void CzlWinDetachWebView2(void* private_handle) noexcept {
    std::unique_ptr<std::shared_ptr<Owner>> owner(static_cast<std::shared_ptr<Owner>*>(private_handle));
    if(owner&&*owner)(*owner)->close();
}
#endif

