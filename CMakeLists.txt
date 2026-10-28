cmake_minimum_required(VERSION 3.24)

project(Bosun VERSION 0.2.3 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)

set(CMAKE_RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")

# Test 只为调试接口里的事件注入（QTest::mouseClick/keyClick）而链接，不跑单元测试框架。
find_package(Qt6 6.8 REQUIRED COMPONENTS Core Gui Quick QuickControls2 Test)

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
        qml/RightSidebar.qml
        qml/PaneArea.qml
        qml/PaneHost.qml
        qml/Icons.qml
        qml/IconButton.qml
        qml/CaptionButton.qml
        qml/AboutDialog.qml
        qml/SmoothScrollBar.qml
    RESOURCES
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
    string(REPLACE "." "," BOSUN_VERSION_RC "${PROJECT_VERSION}")
    set(BOSUN_VERSION_RC "${BOSUN_VERSION_RC},0")
    configure_file("${CMAKE_CURRENT_SOURCE_DIR}/packaging/app.rc.in"
                   "${CMAKE_CURRENT_BINARY_DIR}/app.rc" @ONLY)
    target_sources(Bosun PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/app.rc")
endif()

target_link_libraries(Bosun PRIVATE
    Qt6::Core
    Qt6::Gui
    Qt6::Quick
    Qt6::QuickControls2
    Qt6::Test
    shell32
    ole32
    uuid
)

if (MSVC)
    target_compile_options(Bosun PRIVATE /W4 /permissive-)
else()
    target_compile_options(Bosun PRIVATE -Wall -Wextra)
endif()
