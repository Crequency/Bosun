cmake_minimum_required(VERSION 3.24)

project(Bosun VERSION 0.2.1 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)

set(CMAKE_RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")

# Test 只为调试接口里的事件注入（QTest::mouseClick/keyClick）而链接，不跑单元测试框架。
find_package(Qt6 6.8 REQUIRED COMPONENTS Core Gui Quick QuickControls2 Test)

qt_standard_project_setup()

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

qt_add_qml_module(Bosun
    URI Bosun
    VERSION 1.0
    RESOURCE_PREFIX /qt/qml
    QML_FILES
        Main.qml
        FilePane.qml
        NavigationSidebar.qml
        PreviewPanel.qml
        RightSidebar.qml
        PaneArea.qml
        PaneHost.qml
        components/Icons.qml
        components/IconButton.qml
        components/CaptionButton.qml
        components/AboutDialog.qml
        components/SmoothScrollBar.qml
    RESOURCES
        assets/fonts/FluentSystemIcons-Resizable.ttf
        assets/logo/bosun-64.png
        assets/logo/bosun-256.png
        assets/logo/bosun.ico
    SOURCES
        ${BOSUN_HEADERS}
)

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
