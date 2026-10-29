cmake_minimum_required(VERSION 3.24)

project(Bosun VERSION 0.3.1 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)

set(CMAKE_RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")

# Test 只为调试接口里的事件注入（QTest::mouseClick/keyClick）而链接，不跑单元测试框架。
# Multimedia 提供视频播放（MediaPlayer + VideoOutput）；它不在 Qt 的默认安装集里，
# 由 scripts/bootstrap.ps1 的 qtmultimedia 步骤装进项目工具链。
find_package(Qt6 6.8 REQUIRED COMPONENTS Core Gui Quick QuickControls2 Test Multimedia)

qt_standard_project_setup()

# 所有 QML 都收在 qml/ 这一层（模块根仍是仓库根，URI 保持 Bosun）。
# QTP0004 的 NEW 会为含 QML 的子目录补一份 qmldir，让工具能解析到那些类型；
# 不设这个策略时 CMake 每次配置都会警告"需要为每个子目录生成 qmldir"。
qt_policy(SET QTP0004 NEW)

# 新增源文件不需要改本文件：CONFIGURE_DEPENDS 让 ninja 在目录变化时自动重新 glob。
file(GLOB_RECURSE BOSUN_SOURCES CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/src/*.cpp")
file(GLOB_RECURSE BOSUN_HEADERS CONFIGURE_DEPENDS "${CMAKE_CURRENT_SOURCE_DIR}/src/*.h")

qt_add_executable(Bosun WIN32 ${BOSUN_SOURCES})

target_include_directories(Bosun PRIVATE
    src
    src/core
    src/platform
    src/dev
)

# QML 模块：QML_FILES 全部在 qml/ 下，但目录只有一层，所以不会出现"子目录即子模块"。
# 资源的资源路径仍是 /qt/qml/Bosun/assets/...，与 QML 里的绝对 qrc 引用、src/ 里写死的
# 路径一致；QML 自身落在 /qt/qml/Bosun/qml/*.qml，因此 Icons.qml 里的 "../assets/..."
# 在源码树和 qrc 里指向同一个位置。
qt_add_qml_module(Bosun
    URI Bosun
    VERSION 1.0
    RESOURCE_PREFIX /qt/qml
    QML_FILES
        qml/Main.qml
        qml/FilePane.qml
        qml/NavigationSidebar.qml
        qml/PreviewPanel.qml
        qml/VideoPreviewTool.qml
        qml/RightSidebar.qml
        qml/PaneArea.qml
        qml/PaneHost.qml
        qml/Icons.qml
        qml/IconButton.qml
        qml/CaptionButton.qml
        qml/AboutDialog.qml
        qml/ConfirmDeleteDialog.qml
        qml/ThisPcView.qml
        qml/SettingsWindow.qml
        qml/NavTreeRow.qml
        qml/SmoothScrollBar.qml
    RESOURCES
        # 预览窗格的新前端（ADR 0013）：先随 QRC 打包，等 WebView2 宿主接通再接线。
        web/preview/index.html
        web/preview/style.css
        web/preview/app.js
        web/preview/mock.js
        assets/fonts/FluentSystemIcons-Resizable.ttf
        assets/logo/bosun-64.png
        assets/logo/bosun-256.png
        assets/logo/bosun.ico
    SOURCES
        ${BOSUN_HEADERS}
)

# Windows 资源段（exe 图标 + 版本信息）。MinGW 下由 windres 编译，缺了它：
#   - 资源管理器里 exe 是空白图标；
#   - 任务栏/Alt-Tab 在进程启动前就用 exe 图标渲染，拿不到；
# 版本号从 project(VERSION) 取，rc 里的 FILEVERSION 用逗号分隔（x,y,z,0）。
if (WIN32)
    enable_language(RC)
    set(BOSUN_ICON_PATH "${CMAKE_CURRENT_SOURCE_DIR}/assets/logo/bosun.ico")
    # 供 app.rc.in 的字符串表用（FILEVERSION 走下面带逗号的那份）。
    set(BOSUN_VERSION "${PROJECT_VERSION}")
    string(REPLACE "." "," BOSUN_VERSION_RC "${PROJECT_VERSION}")
    set(BOSUN_VERSION_RC "${BOSUN_VERSION_RC},0")
    configure_file("${CMAKE_CURRENT_SOURCE_DIR}/packaging/app.rc.in"
                   "${CMAKE_CURRENT_BINARY_DIR}/app.rc" @ONLY)
    target_sources(Bosun PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/app.rc")
    if (MINGW)
        # windres 默认按系统 ANSI 码页解析 .rc；app.rc.in 里有中文注释、且 VERSIONINFO 声明的是
        # Unicode 字符串表（Translation 1200），不显式指定 UTF-8 时版本资源会被解析成空值
        # （表现：资源管理器属性页「详细信息」里版本号全空白）。
        set(CMAKE_RC_FLAGS "${CMAKE_RC_FLAGS} --codepage=65001")
    endif()
endif()

target_link_libraries(Bosun PRIVATE
    Qt6::Core
    Qt6::Gui
    Qt6::Quick
    Qt6::QuickControls2
    Qt6::Multimedia
    Qt6::Test
    shell32
    ole32
    uuid
    runtimeobject # WinRT 激活（RoInitialize/RoGetActivationFactory/RoActivateInstance）
    shlwapi # WebView2 资源拦截里用 SHCreateMemStream 把内存字节包成 IStream
)

if (MSVC)
    target_compile_options(Bosun PRIVATE /W4 /permissive-)
else()
    target_compile_options(Bosun PRIVATE -Wall -Wextra)

    # pdf_render.cpp / web_surface.cpp 都手写 COM/WinRT ABI 接口（只有纯虚函数的 vtable）。
    # GCC 13.1 (MinGW) 在 -O2/-O3 下会把这些「从 void* 转回来的接口指针」上的虚调用错误地
    # 去虚化，直接调用纯虚槽位 —— debug/-O1 正常，release 一调 RoGetActivationFactory 出来的
    # 工厂就 0xC0000005。只对这两个文件关闭去虚化（实测 -O3 -fno-devirtualize 正常）。
    set_source_files_properties(
        "${CMAKE_CURRENT_SOURCE_DIR}/src/platform/pdf_render.cpp"
        "${CMAKE_CURRENT_SOURCE_DIR}/src/platform/web_surface.cpp"
        PROPERTIES COMPILE_OPTIONS "-fno-devirtualize"
    )
endif()

# ---- WebView2 Loader（运行时 LoadLibraryW 加载；MSVC 的 import lib 在 MinGW 用不了）----
# 只复制 DLL，不链接 .lib；放在 exe 同目录，web_surface.cpp 里按 applicationDirPath 找。
if (WIN32)
    add_custom_command(
        TARGET Bosun POST_BUILD
        COMMAND ${CMAKE_COMMAND} -E copy_if_different
                "${CMAKE_CURRENT_SOURCE_DIR}/third_party/webview2/x64/WebView2Loader.dll"
                "$<TARGET_FILE_DIR:Bosun>/WebView2Loader.dll"
        COMMENT "Copying WebView2Loader.dll next to Bosun.exe"
    )
endif()

# ---- CrashHelper：独立崩溃看门狗（纯 Win32，不链接 Qt） ----
# 为什么单独一个目标：崩溃弹窗必须在 Bosun 已经死掉之后还能活着；又不能依赖 Qt
# （Qt DLL 可能正是崩溃的那一环）。源码放 tools/crash_helper/，不在 src/ 下，
# 否则会被 BOSUN_SOURCES 的 CONFIGURE_DEPENDS glob 收进 Bosun 目标。
if (WIN32)
    file(TO_CMAKE_PATH "${CMAKE_CURRENT_SOURCE_DIR}/assets/logo/bosun.ico" CRASH_HELPER_ICON)
    file(TO_CMAKE_PATH "${CMAKE_CURRENT_SOURCE_DIR}/tools/crash_helper/crash_helper.manifest"
         CRASH_HELPER_MANIFEST)
    string(REPLACE "." "," CRASH_HELPER_VERSION_RC "${PROJECT_VERSION}")
    set(CRASH_HELPER_VERSION_RC "${CRASH_HELPER_VERSION_RC},0")
    configure_file("${CMAKE_CURRENT_SOURCE_DIR}/tools/crash_helper/crash_helper.rc"
                   "${CMAKE_CURRENT_BINARY_DIR}/crash_helper.rc" @ONLY)

    add_executable(CrashHelper WIN32
        tools/crash_helper/main.cpp
        "${CMAKE_CURRENT_BINARY_DIR}/crash_helper.rc")
    # comctl32 的 TaskDialogIndirect + shell32 的 ShellExecute（打开日志目录）。
    target_link_libraries(CrashHelper PRIVATE comctl32 shell32 user32)
    # 静态链接 CRT/标准库：CrashHelper 要能在"只有自己一个 exe"的目录里跑（崩溃现场的
    # 部署可能已经残缺），也能在 dist 里独立于 MinGW 运行时 DLL 存在。
    if (MINGW)
        target_link_options(CrashHelper PRIVATE -static)
    endif()
    if (MSVC)
        target_compile_options(CrashHelper PRIVATE /W4)
    else()
        target_compile_options(CrashHelper PRIVATE -Wall -Wextra)
    endif()
endif()
