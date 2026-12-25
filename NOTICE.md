# Third-party Notices

1. `crates/clevo-proto` is vendored from [BoringNeko/Clevo-cc30-linux](https://github.com/BoringNeko/Clevo-cc30-linux).
   Licensed under **MIT OR Apache-2.0** (see project repository `LICENSES/`). All copyright and license notices in that crate are preserved unchanged.

2. Visual design parameters (colors such as `#0080FF` / `#1A8CFF`, 24dp group corner radius, 44×24 switch geometry, 40px segmented control geometry, contour and spotlight concepts) are **design specifications referenced from** [ItosEO/COUI-Kit](https://github.com/ItosEO/COUI-Kit) (licensed under **MPL 2.0**).
   The Rust source code in `src/` (including `src/coui.rs` custom `egui` widgets, gradient rings, spring easing and layouts) is an **original Rust implementation** written for `egui`, and contains no Kotlin/Java source files copied from COUI-Kit.

3. ColorOS is a trademark of OPPO; Clevo / Control Center names belong to their respective owners. This is an unofficial personal tool.
