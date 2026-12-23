//! The camera other programs on a Windows 11 PC see: a small DLL that Windows'
//! camera service (the "Frame Server") loads. It shows the pictures the host
//! puts into shared memory (`eternal_wire::camera::feed`), and a still picture
//! while there are none.
//!
//! The service serves every camera on the PC, so this stays small and careful:
//! it decodes nothing, never waits inside a call, checks what it reads, and
//! has no path that panics on what another program does.
//!
//! What it writes back is one thing: this program takes pictures now. The
//! service opens a camera for any user who knows its link, so the host decides
//! who sees something, and everybody else gets the still picture.
//!
//! The order of calls and the attributes a camera needs were learned from two
//! samples under the MIT licence. No file of theirs is used.
//!
//! - VCamSample, <https://github.com/smourier/VCamSample>,
//!   Copyright (c) 2024-2026 Simon Mourier
//! - Windows-Camera, <https://github.com/microsoft/Windows-Camera>,
//!   Copyright (c) Microsoft Corporation
//!
//! > Permission is hereby granted, free of charge, to any person obtaining a
//! > copy of this software and associated documentation files (the
//! > "Software"), to deal in the Software without restriction, including
//! > without limitation the rights to use, copy, modify, merge, publish,
//! > distribute, sublicense, and/or sell copies of the Software, and to permit
//! > persons to whom the Software is furnished to do so, subject to the
//! > following conditions:
//! >
//! > The above copyright notice and this permission notice shall be included
//! > in all copies or substantial portions of the Software.
//! >
//! > THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
//! > OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
//! > MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN
//! > NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
//! > DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
//! > OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
//! > USE OR OTHER DEALINGS IN THE SOFTWARE.

pub mod still;

#[cfg(windows)]
mod activate;
#[cfg(windows)]
mod memory;
#[cfg(windows)]
mod source;
#[cfg(windows)]
mod stream;

#[cfg(windows)]
pub use activate::{DllCanUnloadNow, DllGetClassObject};
