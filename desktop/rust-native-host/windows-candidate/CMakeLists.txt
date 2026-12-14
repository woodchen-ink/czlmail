cmake_minimum_required(VERSION 3.22)
project(czlmail_original_windows_candidate LANGUAGES CXX)
if(NOT WIN32)
    message(FATAL_ERROR "Only the explicit Windows candidate may build this support library")
endif()
if(NOT DEFINED CZL_WEBVIEW2_SDK_INCLUDE OR
   NOT EXISTS "${CZL_WEBVIEW2_SDK_INCLUDE}/WebView2.h")
    message(FATAL_ERROR "Point to the separately reviewed local WebView2 SDK include directory")
endif()

add_library(czlmail_win_original_candidate STATIC
    czl_legacy_wails_owner.cpp
    czl_original_webview2.cpp)
set_target_properties(czlmail_win_original_candidate PROPERTIES CXX_STANDARD 17 CXX_STANDARD_REQUIRED YES)
target_include_directories(czlmail_win_original_candidate PRIVATE "${CZL_WEBVIEW2_SDK_INCLUDE}")
target_compile_definitions(czlmail_win_original_candidate PRIVATE UNICODE _UNICODE)
target_link_libraries(czlmail_win_original_candidate PRIVATE user32 ole32)
# The Rust Tauri candidate links this support library explicitly. Its
# audited baked original export and real native window admission are not
# supplied by this CMake file, and the legacy release build never sees it.

