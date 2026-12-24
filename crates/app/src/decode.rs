//! Turns image files into something that can be drawn: pixels, at the size they are
//! shown and no larger, or the lines and letters of a drawing.
//! Everything here is safe to call away from the main thread.

use std::collections::HashMap;
use std::ffi::c_void;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AnyThread, Message};
use objc2_app_kit::{NSFont, NSGraphicsContext, NSImage, NSImageRep};
use objc2_core_foundation::{CFData, CFRetained, CFString, CFURL};
use objc2_core_graphics::{CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, kCGColorSpaceSRGB};
use peekabyte_core::svg;
#[expect(deprecated)] // The replacements only take font files on disk.
use objc2_core_text::CTFontManagerRegisterGraphicsFont;
use objc2_core_text::{CTFont, CTFontDescriptor, CTFontManagerCreateFontDescriptorsFromData};
use objc2_foundation::{
    NSData, NSDataBase64DecodingOptions, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyOrientation, kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
    kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceShouldCache,
    kCGImageSourceShouldCacheImmediately, kCGImageSourceThumbnailMaxPixelSize,
};

/// The longest side of a drawing in pixels, since it has none of its own. Photos
/// this wide are sharp enough, and are not loaded again when zoomed further.
pub const MAX_SIDE: f64 = 4096.0;

/// A drawing that takes longer than this is turned into pixels once, because it
/// could not be drawn again and again while scrolling.
const QUICK: Duration = Duration::from_millis(12);
/// How many pixels wide a drawing is when it is timed.
const TRIAL: f64 = 256.0;

/// An image that is ready to be drawn.
pub enum Ready {
    Pixels(CFRetained<CGImage>),
    Drawing(Vector),
}

/// The lines and letters of an SVG. It is drawn from them each time, which takes
/// a twentieth of the memory of a picture and is sharp at any size.
/// `NSImage` is left out, because it makes a picture of all of it for each draw.
pub struct Vector(Retained<NSImageRep>);

// It may be made by one thread and drawn by another, one at a time.
unsafe impl Send for Vector {}

impl Vector {
    /// Draws into the current view or bitmap.
    pub fn draw(&self, frame: NSRect) {
        let Some(current) = NSGraphicsContext::currentContext() else { return };
        let context = current.CGContext();
        CGContext::save_g_state(Some(&context));
        CGContext::translate_ctm(Some(&context), frame.origin.x, frame.origin.y);
        if current.isFlipped() {
            CGContext::translate_ctm(Some(&context), 0.0, frame.size.height);
            CGContext::scale_ctm(Some(&context), 1.0, -1.0);
        }
        autoreleasepool(|_| self.0.drawInRect(NSRect::new(NSPoint::new(0.0, 0.0), frame.size)));
        CGContext::restore_g_state(Some(&context));
    }

    /// As pixels, and how long it took to make them.
    fn pixels(&self, width: f64, height: f64) -> Option<(CFRetained<CGImage>, Duration)> {
        let started = Instant::now();
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
        let context = unsafe {
            CGBitmapContextCreate(null_mut(), width as usize, height as usize, 8, 0, Some(&space), CGImageAlphaInfo::PremultipliedLast.0)
        }?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&NSGraphicsContext::graphicsContextWithCGContext_flipped(&context, false)));
        self.draw(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width, height)));
        NSGraphicsContext::restoreGraphicsState_class();
        Some((CGBitmapContextCreateImage(Some(&context))?, started.elapsed()))
    }

    /// Whether it can be drawn while scrolling. The first try also loads fonts.
    fn is_quick(&self, size: NSSize) -> bool {
        let height = (TRIAL * size.height / size.width).clamp(1.0, 4.0 * TRIAL);
        (0..2).any(|_| self.pixels(TRIAL, height).is_some_and(|(_, took)| took <= QUICK))
    }
}

/// The bytes of an image, on disk or downloaded.
#[derive(Clone)]
pub enum Data {
    File(PathBuf),
    Memory(Arc<[u8]>),
}

/// What is known about an image before decoding it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Info {
    /// One point for each pixel, as in browsers.
    pub size: NSSize,
    /// A drawing stays sharp at any size.
    pub is_drawing: bool,
    pub frames: usize,
}

impl Info {
    /// How many pixels wide the image gets when asked for `width`.
    pub fn pixel_width(&self, width: f64) -> f64 {
        let NSSize { width: own, height } = self.size;
        width.min(if self.is_drawing { MAX_SIDE * own / own.max(height) } else { own })
    }
}

impl Data {
    /// Reads the size from the start of the image. `None` if it is not one.
    pub fn info(&self) -> Option<Info> {
        autoreleasepool(|_| {
            if self.is_svg() {
                let (width, height) = svg::size(&self.text()?)?;
                return Some(Info { size: NSSize::new(width, height), is_drawing: true, frames: 1 });
            }
            let source = self.source()?;
            let properties = unsafe { source.properties_at_index(0, None) }?;
            let properties: &NSDictionary<NSString, AnyObject> = unsafe { bridge(&*properties) };
            let number = |key: &CFString| {
                let value = properties.objectForKey(unsafe { bridge::<_, NSString>(key) })?;
                Some(value.downcast_ref::<NSNumber>()?.as_f64())
            };
            let width = number(unsafe { kCGImagePropertyPixelWidth })?;
            let height = number(unsafe { kCGImagePropertyPixelHeight })?;
            // Phones store sideways photos with a note to turn them.
            let sideways = number(unsafe { kCGImagePropertyOrientation }).is_some_and(|o| o >= 5.0);
            let size = if sideways { NSSize::new(height, width) } else { NSSize::new(width, height) };
            Some(Info { size, is_drawing: false, frames: unsafe { source.count() } })
        })
    }

    /// Gets the image ready to be drawn. `may_stay` allows a drawing to remain one,
    /// if that is quick enough. Pixels are `width` wide, as far as
    /// `Info::pixel_width` allows.
    pub fn ready(&self, info: Info, width: f64, may_stay: bool) -> Option<Ready> {
        autoreleasepool(|_| {
            if !info.is_drawing {
                return self.thumbnail(info, width).map(Ready::Pixels);
            }
            let drawing = self.drawing()?;
            if may_stay && drawing.is_quick(info.size) {
                return Some(Ready::Drawing(drawing));
            }
            let ratio = info.pixel_width(width) / info.size.width;
            let side = |points: f64| (points * ratio).ceil().max(1.0);
            drawing.pixels(side(info.size.width), side(info.size.height)).map(|(pixels, _)| Ready::Pixels(pixels))
        })
    }

    /// The lines and letters of an SVG. This takes about a millisecond.
    pub fn drawing(&self) -> Option<Vector> {
        autoreleasepool(|_| {
            let text = adapt(&self.text()?);
            let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(text.as_bytes()))?;
            image.representations().firstObject().map(Vector)
        })
    }

    fn is_svg(&self) -> bool {
        match self {
            Data::File(path) => path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")),
            Data::Memory(bytes) => {
                let start = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).trim_start().to_ascii_lowercase();
                start.starts_with("<svg") || start.starts_with("<?xml") || start.starts_with("<!--")
            }
        }
    }

    fn text(&self) -> Option<String> {
        match self {
            Data::File(path) => String::from_utf8(std::fs::read(path).ok()?).ok(),
            Data::Memory(bytes) => String::from_utf8(bytes.to_vec()).ok(),
        }
    }

    fn source(&self) -> Option<CFRetained<CGImageSource>> {
        let options = options(&[(unsafe { kCGImageSourceShouldCache }, &NSNumber::new_bool(false))]);
        unsafe {
            match self {
                Data::File(path) => CGImageSource::with_url(cf_url(&file_url(path)), Some(bridge(&*options))),
                Data::Memory(bytes) => {
                    let data = NSData::with_bytes(bytes);
                    CGImageSource::with_data(bridge::<_, CFData>(&*data), Some(bridge(&*options)))
                }
            }
        }
    }

    fn thumbnail(&self, info: Info, width: f64) -> Option<CFRetained<CGImage>> {
        let ratio = info.pixel_width(width) / info.size.width;
        let side = (info.size.width.max(info.size.height) * ratio).ceil().max(1.0);
        let yes = NSNumber::new_bool(true);
        unsafe {
            let options = options(&[
                (kCGImageSourceCreateThumbnailFromImageAlways, &yes),
                (kCGImageSourceCreateThumbnailWithTransform, &yes),
                (kCGImageSourceShouldCacheImmediately, &yes),
                (kCGImageSourceThumbnailMaxPixelSize, &NSNumber::new_f64(side)),
            ]);
            self.source()?.thumbnail_at_index(0, Some(bridge(&*options)))
        }
    }
}

pub fn file_url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

pub fn cf_url(url: &NSURL) -> &CFURL {
    unsafe { bridge(url) }
}

/// Views an object as its twin in the other framework.
///
/// # Safety
/// `T` and `U` must be a pair that Apple documents as interchangeable.
unsafe fn bridge<T, U>(object: &T) -> &U {
    unsafe { &*(object as *const T).cast::<c_void>().cast::<U>() }
}

fn options(pairs: &[(&CFString, &NSNumber)]) -> Retained<NSDictionary<NSString, NSNumber>> {
    let keys: Vec<&NSString> = pairs.iter().map(|(key, _)| unsafe { bridge(*key) }).collect();
    let values: Vec<_> = pairs.iter().map(|(_, value)| (*value).retain()).collect();
    NSDictionary::from_retained_objects(&keys, &values)
}

/// Makes the text of an SVG ready for macOS, with the fonts stored inside it.
fn adapt(text: &str) -> String {
    let embedded: HashMap<&str, String> = svg::embedded_fonts(text)
        .into_iter()
        .filter_map(|(family, data)| Some((family, register_font(data)?)))
        .collect();
    svg::adapt(text, |name| {
        let name = match name {
            "sans-serif" | "system-ui" => "Helvetica",
            "serif" => "Times New Roman",
            "monospace" => "Menlo",
            name => embedded.get(name).map_or(name, String::as_str),
        };
        let font = NSFont::fontWithName_size(&NSString::from_str(name), 100.0)?;
        // Drawings look fonts up by family.
        Some(svg::Font { name: font.familyName()?.to_string(), middle: (font.ascender() + font.descender()) / 200.0 })
    })
}

/// Makes a font available to this app only, and returns its name. Files often
/// share a font, so each is loaded once.
fn register_font(base64: &str) -> Option<String> {
    static KNOWN: LazyLock<Mutex<HashMap<u64, Option<String>>>> = LazyLock::new(Mutex::default);
    let mut hasher = DefaultHasher::new();
    base64.hash(&mut hasher);
    let mut known = KNOWN.lock().ok()?;
    known.entry(hasher.finish()).or_insert_with(|| load_font(base64)).clone()
}

fn load_font(base64: &str) -> Option<String> {
    let data = NSData::initWithBase64EncodedString_options(
        NSData::alloc(),
        &NSString::from_str(base64),
        NSDataBase64DecodingOptions(0),
    )?;
    unsafe {
        let descriptors = CTFontManagerCreateFontDescriptorsFromData(bridge(&*data));
        let first = (descriptors.count() > 0).then(|| descriptors.value_at_index(0).cast::<CTFontDescriptor>())?;
        let font = CTFont::with_font_descriptor(&*first, 0.0, std::ptr::null());
        #[expect(deprecated)]
        let _ = CTFontManagerRegisterGraphicsFont(&font.graphics_font(null_mut()), null_mut());
        Some(font.post_script_name().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg_of(size: &str) -> Data {
        Data::Memory(format!("<svg xmlns='http://www.w3.org/2000/svg' {size}><rect width='10' height='10' fill='#ff0000'/></svg>").into_bytes().into())
    }

    /// Width and height in pixels.
    fn pixels(data: &Data, width: f64) -> (usize, usize) {
        match data.ready(data.info().unwrap(), width, false) {
            Some(Ready::Pixels(image)) => (CGImage::width(Some(&image)), CGImage::height(Some(&image))),
            _ => panic!("it has no pixels"),
        }
    }

    #[test]
    fn only_quick_drawings_stay_drawings() {
        let is_drawing = |data: &Data| matches!(data.ready(data.info().unwrap(), 100.0, true), Some(Ready::Drawing(_)));
        assert!(is_drawing(&svg_of("width='20' height='10'")));
        assert!(is_drawing(&svg_of("width='1' height='90000'")));
        let line = "<path d='M0 0C9 9 0 9 9 0' fill='none' stroke='#ff0000'/>";
        let slow = format!("<svg xmlns='http://www.w3.org/2000/svg' width='20' height='10'>{}</svg>", line.repeat(100_000));
        assert!(!is_drawing(&Data::Memory(slow.into_bytes().into())));
    }

    #[test]
    fn drawings_get_the_pixels_asked_for() {
        let data = svg_of("width='20' height='10'");
        let info = data.info().unwrap();
        assert_eq!(info, Info { size: NSSize::new(20.0, 10.0), is_drawing: true, frames: 1 });
        assert_eq!(pixels(&data, 200.0), (200, 100));
        // The longest side has a limit, whichever it is.
        for (size, limit) in [("width='20' height='10'", (4096, 2048)), ("width='10' height='20'", (2048, 4096))] {
            assert_eq!(pixels(&svg_of(size), 9000.0), limit);
        }
    }

    #[test]
    fn photos_are_never_enlarged() {
        // A 2 by 1 pixel GIF.
        let gif = b"GIF89a\x02\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x02\0\x01\0\0\x02\x02D\x01\0;";
        let data = Data::Memory(gif.to_vec().into());
        let info = data.info().unwrap();
        assert_eq!((info.size, info.is_drawing, info.frames), (NSSize::new(2.0, 1.0), false, 1));
        assert_eq!(pixels(&data, 500.0).0, 2);
    }

    #[test]
    fn other_data_is_not_an_image() {
        assert_eq!(Data::Memory(b"hello".to_vec().into()).info(), None);
        assert_eq!(Data::File("/nonexistent.png".into()).info(), None);
        assert_eq!(Data::File("/nonexistent.svg".into()).info(), None);
    }

    #[test]
    fn drawings_name_fonts_by_family() {
        // The only name macOS follows in a drawing.
        assert_eq!(adapt("<text font-family=\"Nope, Menlo-Regular\">"), "<text font-family=\"Menlo\">");
        assert_eq!(adapt("<text font-family=\"BradleyHandITCTT-Bold\">"), "<text font-family=\"Bradley Hand\">");
    }
}
