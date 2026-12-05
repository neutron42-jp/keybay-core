pub mod preedit {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "preedit-plugin",
    });
}

pub mod segmenter {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "segmenter-plugin",
        with: {
            "keybay:ime/types": super::preedit::keybay::ime::types,
            "keybay:ime/host": super::preedit::keybay::ime::host,
        },
    });
}

pub mod converter {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "converter-plugin",
        with: {
            "keybay:ime/types": super::preedit::keybay::ime::types,
            "keybay:ime/host": super::preedit::keybay::ime::host,
        },
    });
}

pub use preedit::keybay::ime::host::{self, Host as KeybayHostTrait};
pub use preedit::keybay::ime::types as wit_types;
