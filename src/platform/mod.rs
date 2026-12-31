//! Платформенные реализации по ОС: правки под macOS живут в `macos/`, под Windows — в `windows/`.
//! Общий код обращается к текущей ОС только через `crate::platform::current`.

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

#[cfg(target_os = "macos")]
pub use macos as current;
#[cfg(windows)]
pub use windows as current;
