#pragma once

#include <fcitx-config/configuration.h>
#include <fcitx-utils/stringutils.h>

namespace fcitx {

FCITX_CONFIGURATION(
    KeybayEngineConfig,
    ExternalOption openKeybaySettings{
        this, "openKeybaySettings",
        "Open Keybay Settings",
        stringutils::concat("keybay-settings")};);

} // namespace fcitx
