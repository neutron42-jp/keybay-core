add_library(keybay SHARED
    src/keybay_engine.cpp
    src/keybay_state.cpp
    src/keybay_candidate.cpp
)

add_dependencies(keybay keybay_core_rust)

target_include_directories(keybay PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}/include"
    "${CMAKE_CURRENT_SOURCE_DIR}/src"
)

target_link_libraries(keybay PRIVATE
    Fcitx5::Core
    Fcitx5::Config
    Fcitx5::Utils
    "${KEYBAY_CORE_STATIC_LIB}"
    dl
    pthread
    m
)

set_target_properties(keybay PROPERTIES PREFIX "")

install(TARGETS keybay DESTINATION "${FCITX_INSTALL_LIBDIR}/fcitx5")
install(FILES "${CMAKE_CURRENT_SOURCE_DIR}/keybay-addon.conf.in"
        RENAME keybay.conf
        DESTINATION "${FCITX_INSTALL_PKGDATADIR}/addon")
install(FILES "${CMAKE_CURRENT_SOURCE_DIR}/keybay-im.conf.in"
        RENAME keybay.conf
        DESTINATION "${FCITX_INSTALL_PKGDATADIR}/inputmethod")
