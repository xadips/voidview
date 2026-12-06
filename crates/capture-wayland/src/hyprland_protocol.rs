//! Client bindings for `hyprland-toplevel-mapping-v1`, generated from
//! `protocols/hyprland-toplevel-mapping-v1.xml` (hyprland-protocols v0.8.0, BSD-3-Clause, kept
//! verbatim with its license header).

pub mod toplevel_mapping {
    pub mod client {
        use wayland_client;
        use wayland_protocols::ext::foreign_toplevel_list::v1::client::*;
        use wayland_protocols_wlr::foreign_toplevel::v1::client::*;

        pub mod __interfaces {
            use wayland_protocols::ext::foreign_toplevel_list::v1::client::__interfaces::*;
            use wayland_protocols_wlr::foreign_toplevel::v1::client::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/hyprland-toplevel-mapping-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/hyprland-toplevel-mapping-v1.xml");
    }
}
