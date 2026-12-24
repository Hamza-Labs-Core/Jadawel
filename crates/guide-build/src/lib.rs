// SPDX-License-Identifier: MPL-2.0
//! Puts the user guide into the app, for the build script of `jadawel-slint`.
//!
//! A crate of its own: with Maktab-Kit as a build dependency of `jadawel-slint`, the feature
//! `maktab-kit/winit` there would count for the build script too, and build Slint for it.
pub use maktab_kit::guide::embed;
