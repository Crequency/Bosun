cmake_minimum_required(VERSION 3.24)

project(Bosun VERSION 0.1.0 LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_AUTOMOC ON)

set(CMAKE_RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin")

find_package(Qt6 6.8 REQUIRED COMPONENTS Core Gui Quick QuickControls2)

qt_standard_project_setup()

qt_add_executable(Bosun WIN32
    src/main.cpp
    src/core/file_utils.cpp
    src/core/directory_model.cpp
    src/core/tabbed_directory.cpp
    src/core/session_store.cpp
    src/core/file_operations.cpp
    src/core/clipboard_helper.cpp
    src/platform/win_fs.cpp
    src/platform/shell_icons.cpp
    src/platform/drag_helper.cpp
    src/platform/system_places.cpp
    src/platform/file_inspector.cpp
    src/platform/thumbnail_provider.cpp
    src/platform/shell_context_menu.cpp
)

target_include_directories(Bosun PRIVATE
    src
    src/core
    src/platform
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
    SOURCES
        src/core/directory_model.h
        src/core/tabbed_directory.h
        src/core/session_store.h
        src/core/file_operations.h
        src/core/clipboard_helper.h
        src/platform/drag_helper.h
        src/platform/system_places.h
        src/platform/file_inspector.h
        src/platform/shell_context_menu.h
)

target_link_libraries(Bosun PRIVATE
    Qt6::Core
    Qt6::Gui
    Qt6::Quick
    Qt6::QuickControls2
    shell32
    ole32
    uuid
)

if (MSVC)
    target_compile_options(Bosun PRIVATE /W4 /permissive-)
else()
    target_compile_options(Bosun PRIVATE -Wall -Wextra)
endif()
