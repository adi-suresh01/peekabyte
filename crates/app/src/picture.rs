//! A picture that the display reads straight from memory, so there is never a
//! second copy of it.

use std::ops::Range;
use std::ptr::null_mut;

use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString};
use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB};
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_quartz_core::CALayer;

/// Names of pixel formats: 4 bytes in color, and 1 byte of brightness.
const COLOR: u32 = u32::from_be_bytes(*b"BGRA");
const GRAY: u32 = u32::from_be_bytes(*b"L008");

pub struct Picture {
    surface: CFRetained<IOSurfaceRef>,
    pub width: usize,
    pub height: usize,
    is_gray: bool,
}

/// Access to the pixels, which ends when this is dropped.
struct Pixels<'a> {
    picture: &'a Picture,
    options: IOSurfaceLockOptions,
}

impl<'a> Pixels<'a> {
    fn of(picture: &'a Picture, options: IOSurfaceLockOptions) -> Self {
        unsafe { picture.surface.lock(options, null_mut()) };
        Self { picture, options }
    }

    /// A row of a picture whose pixels are of type `T`.
    fn row<T>(&self, y: usize) -> *mut T {
        let surface = &self.picture.surface;
        assert!(y < self.picture.height && self.picture.width * size_of::<T>() <= surface.bytes_per_row());
        unsafe { surface.base_address().cast::<u8>().as_ptr().add(y * surface.bytes_per_row()).cast() }
    }

    fn read<T>(&self, y: usize) -> &[T] {
        unsafe { std::slice::from_raw_parts(self.row(y), self.picture.width) }
    }
}

impl Drop for Pixels<'_> {
    fn drop(&mut self) {
        unsafe { self.picture.surface.unlock(self.options, null_mut()) };
    }
}

impl Picture {
    /// `None` if there is no memory for it.
    pub fn new(width: usize, height: usize) -> Option<Self> {
        Self::create(width, height, false)
    }

    fn create(width: usize, height: usize, is_gray: bool) -> Option<Self> {
        let number = |n: usize| CFNumber::new_i64(n as i64);
        let (size, format) = if is_gray { (1, GRAY) } else { (4, COLOR) };
        let keys: [&CFString; 4] = unsafe { [kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, kIOSurfacePixelFormat] };
        let values = [number(width), number(height), number(size), number(format as usize)];
        let values: Vec<&CFNumber> = values.iter().map(|v| &**v).collect();
        let surface = unsafe { IOSurfaceRef::new(CFDictionary::from_slices(&keys, &values).as_opaque()) }?;
        Some(Self { surface, width, height, is_gray })
    }

    /// Whether it can be drawn over: in color, of this size, and off the screen.
    pub fn is_free(&self, width: usize, height: usize) -> bool {
        !self.is_gray && self.width == width && self.height == height && !self.surface.is_in_use()
    }

    /// Draws with the origin at the top left and `dots` pixels to a point.
    pub fn draw(&self, dots: f64, draw: impl FnOnce(&CGContext)) {
        let pixels = Pixels::of(self, IOSurfaceLockOptions::empty());
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
        let info = CGImageAlphaInfo::NoneSkipFirst.0 | CGImageByteOrderInfo::Order32Little.0;
        let row = self.surface.bytes_per_row();
        let context = unsafe { CGBitmapContextCreate(pixels.row::<u32>(0).cast(), self.width, self.height, 8, row, space.as_deref(), info) };
        if let Some(context) = context {
            CGContext::translate_ctm(Some(&context), 0.0, self.height as f64);
            CGContext::scale_ctm(Some(&context), dots, -dots);
            draw(&context);
        }
    }

    /// Takes over what is in another picture of the same size, `up` rows higher.
    /// Returns the rows that are still to be drawn.
    pub fn take_moved(&self, old: &Picture, up: isize) -> Range<usize> {
        let by = up.unsigned_abs();
        if (old.width, old.height) != (self.width, self.height) || by >= self.height {
            return 0..self.height;
        }
        let (from, to) = (Pixels::of(old, IOSurfaceLockOptions::ReadOnly), Pixels::of(self, IOSurfaceLockOptions::empty()));
        let (first_from, first_to) = if up >= 0 { (by, 0) } else { (0, by) };
        for y in 0..self.height - by {
            let row = unsafe { std::slice::from_raw_parts_mut(to.row::<u32>(first_to + y), self.width) };
            if old.is_gray {
                for (to, v) in row.iter_mut().zip(from.read::<u8>(first_from + y)) {
                    *to = 0xff00_0000 | (u32::from(*v) * 0x01_0101);
                }
            } else {
                row.copy_from_slice(from.read(first_from + y));
            }
        }
        if up >= 0 { self.height - by..self.height } else { 0..by }
    }

    /// The same picture with a quarter of the memory, if it has no colors.
    pub fn without_color(&self) -> Option<Self> {
        let from = Pixels::of(self, IOSurfaceLockOptions::ReadOnly);
        // Red, green and blue are the same in every pixel.
        let is_gray = |row: &[u32]| row.iter().fold(0, |differs, p| differs | ((p ^ (p >> 8)) & 0xffff)) == 0;
        if self.is_gray || !(0..self.height).all(|y| is_gray(from.read(y))) {
            return None;
        }
        let new = Self::create(self.width, self.height, true)?;
        let to = Pixels::of(&new, IOSurfaceLockOptions::empty());
        for y in 0..self.height {
            let row = unsafe { std::slice::from_raw_parts_mut(to.row::<u8>(y), self.width) };
            row.iter_mut().zip(from.read::<u32>(y)).for_each(|(to, p)| *to = *p as u8);
        }
        drop(to);
        Some(new)
    }

    pub fn show_in(&self, layer: &CALayer, dots: f64) {
        let surface: &IOSurfaceRef = &self.surface;
        layer.setContentsScale(dots);
        // Layers take surfaces as they are, but only say so in the documentation.
        unsafe { layer.setContents(Some(&*std::ptr::from_ref(surface).cast::<AnyObject>())) };
    }

    #[cfg(feature = "drive")]
    pub fn color_at(&self, x: usize, y: usize) -> String {
        let pixels = Pixels::of(self, IOSurfaceLockOptions::ReadOnly);
        let color = if self.is_gray { u32::from(pixels.read::<u8>(y)[x]) * 0x01_0101 } else { pixels.read::<u32>(y)[x] & 0xff_ffff };
        format!("{color:06x}")
    }

    #[cfg(feature = "drive")]
    pub fn bytes(&self) -> usize {
        self.surface.bytes_per_row() * self.height
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted(width: usize, height: usize, color: bool) -> Picture {
        let picture = Picture::new(width, height).unwrap();
        picture.draw(1.0, |c| {
            for y in 0..height {
                let v = y as f64 / 255.0;
                CGContext::set_rgb_fill_color(Some(c), v, v, if color && y == 5 { 1.0 } else { v }, 1.0);
                let row = objc2_foundation::NSRect::new(objc2_foundation::NSPoint::new(0.0, y as f64), objc2_foundation::NSSize::new(width as f64, 1.0));
                CGContext::fill_rect(Some(c), row);
            }
        });
        picture
    }

    fn rows(picture: &Picture) -> Vec<u32> {
        let pixels = Pixels::of(picture, IOSurfaceLockOptions::ReadOnly);
        (0..picture.height).map(|y| if picture.is_gray { u32::from(pixels.read::<u8>(y)[3]) * 0x01_0101 } else { pixels.read::<u32>(y)[3] & 0xff_ffff }).collect()
    }

    #[test]
    fn scrolling_keeps_what_was_there() {
        let gray = |y: u32| y * 0x01_0101;
        for old in [painted(21, 40, false), painted(21, 40, false).without_color().unwrap()] {
            let new = Picture::new(21, 40).unwrap();
            assert_eq!(new.take_moved(&old, 10), 30..40);
            assert_eq!(rows(&new)[..30], (10..40).map(gray).collect::<Vec<_>>());
            assert_eq!(new.take_moved(&old, -10), 0..10);
            assert_eq!(rows(&new)[10..], (0..30).map(gray).collect::<Vec<_>>());
            assert_eq!(new.take_moved(&old, 0), 40..40);
            // Too far, or another size: all of it is new.
            assert_eq!((new.take_moved(&old, 40), new.take_moved(&old, -99)), (0..40, 0..40));
            assert_eq!(Picture::new(21, 50).unwrap().take_moved(&old, 0), 0..50);
        }
    }

    #[test]
    fn only_pictures_without_colors_lose_them() {
        let picture = painted(330, 40, false);
        let gray = picture.without_color().unwrap();
        assert_eq!(rows(&gray), rows(&picture));
        assert!(gray.surface.bytes_per_row() * 2 < picture.surface.bytes_per_row());
        assert!(painted(330, 40, true).without_color().is_none());
    }
}
