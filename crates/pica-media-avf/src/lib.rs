//! AVFoundation playback for Pica (macOS only; an empty crate elsewhere).
//!
//! `AVPlayer` plays audio and video; video frames are pulled as
//! `420YpCbCr8BiPlanarFullRange` `CVPixelBuffer`s from an `AVPlayerItemVideoOutput` and handed to GPUI's
//! `surface` element without a copy. All calls happen on the main thread (the
//! UI thread on macOS): [`AvfBackend::open`] refuses to run anywhere else.
//! Decoding itself runs on AVFoundation's own threads; nothing here waits for
//! it.
//!
//! Which files play is decided by the system at open time (`AVAsset`'s own
//! playability and the item's status), never assumed from the extension.
//!
//! # Safety
//!
//! This crate is the only place with platform FFI, so it opts out of the
//! workspace's `unsafe_code = "forbid"` (see `Cargo.toml`). Each `unsafe` block
//! names the invariant it relies on: objects are used only on the main thread
//! (checked by `MainThreadMarker`), pointers passed to Objective-C are valid
//! for the call, and returned objects are owned `Retained` values.

#![cfg(target_os = "macos")]

mod backend;
mod time;

pub use backend::AvfBackend;
