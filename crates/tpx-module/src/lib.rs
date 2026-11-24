//! The tp-proxy Envoy dynamic module: `libtpx_module.so`, loaded by stock
//! Envoy v1.37.0 as `dynamic_module_config: { name: tpx_module }`. All of it
//! is in `tpx-module-sdk` and `tpx-filter`; this crate only declares the
//! entry points.

use envoy_proxy_dynamic_modules_rust_sdk::declare_init_functions;

declare_init_functions!(init, tpx_module_sdk::new_http_filter_config);

fn init() -> bool {
    true
}
