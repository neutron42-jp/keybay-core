cmake_minimum_required(VERSION 3.21)
project(keybay VERSION 0.1.0 LANGUAGES CXX)

include(GNUInstallDirs)
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

find_program(CARGO_EXECUTABLE cargo REQUIRED)
find_package(Fcitx5Core REQUIRED)
find_package(Fcitx5Config REQUIRED)
find_package(Fcitx5Utils REQUIRED)

set(KEYBAY_RUST_PROFILE "release")
set(KEYBAY_CORE_STATIC_LIB "${CMAKE_SOURCE_DIR}/target/${KEYBAY_RUST_PROFILE}/libkeybay_core.a")

add_custom_target(keybay_core_rust ALL
    COMMAND "${CARGO_EXECUTABLE}" build --release -p keybay-ffi
    WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}"
    BYPRODUCTS "${KEYBAY_CORE_STATIC_LIB}"
    COMMENT "Building Rust keybay_core static library"
    USES_TERMINAL
)

add_subdirectory(fcitx5-keybay)

install(PROGRAMS "${CMAKE_SOURCE_DIR}/keybay-settings/keybay_settings.py"
        RENAME keybay-settings
        DESTINATION "${FCITX_INSTALL_BINDIR}")
install(FILES "${CMAKE_SOURCE_DIR}/keybay-settings/keybay-settings.desktop"
        RENAME dev.keybay.Settings.desktop
        DESTINATION "${FCITX_INSTALL_DATADIR}/applications")
install(FILES "${CMAKE_SOURCE_DIR}/assets/icons/keybay.svg"
        RENAME keybay.svg
        DESTINATION "${FCITX_INSTALL_DATADIR}/icons/hicolor/scalable/apps")
install(FILES "${CMAKE_SOURCE_DIR}/assets/icons/keybay.svg"
        RENAME fcitx-keybay.svg
        DESTINATION "${FCITX_INSTALL_DATADIR}/icons/hicolor/scalable/apps")
install(FILES "${CMAKE_SOURCE_DIR}/assets/icons/keybay.svg"
        RENAME org.fcitx.Fcitx5.fcitx-keybay.svg
        DESTINATION "${FCITX_INSTALL_DATADIR}/icons/hicolor/scalable/apps")
install(FILES "${CMAKE_SOURCE_DIR}/assets/icons/keybay.svg"
        RENAME dev.keybay.Settings.svg
        DESTINATION "${FCITX_INSTALL_DATADIR}/icons/hicolor/scalable/apps")
