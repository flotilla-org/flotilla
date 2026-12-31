//! Rectangles, discs and text, with Core Graphics, on a layer of the window's
//! view. It is a new picture each time, which only a test can afford.
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImageAlphaInfo};
use objc2_quartz_core::{CALayer, CATransaction};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rigging_window::{Point, Rect, Size, Surface};

use crate::field::line_of;

pub type Color = [f64; 4];

pub struct Canvas {
    layer: Retained<CALayer>,
    // The layer is in its view.
    _surface: Surface,
}

pub struct Picture {
    context: CFRetained<CGContext>,
    size: Size,
}

impl Canvas {
    pub fn new(surface: Surface) -> Self {
        let layer = CALayer::new();
        let view: *mut AnyObject = match surface.window_handle().expect("a handle").as_raw() {
            RawWindowHandle::AppKit(handle) => {
                let view = handle.ns_view.as_ptr().cast::<AnyObject>();
                // SAFETY: the surface keeps the view, which answers this.
                let _: () = unsafe { msg_send![view, setWantsLayer: true] };
                view
            }
            RawWindowHandle::UiKit(handle) => handle.ui_view.as_ptr().cast(),
            other => panic!("{other:?}"),
        };
        // SAFETY: as above, on the main thread.
        let above: Retained<CALayer> = unsafe { msg_send![view, layer] };
        above.addSublayer(&layer);
        Self { layer, _surface: surface }
    }

    pub fn draw(&self, size: Size, scale: f32, draw: impl FnOnce(&Picture)) {
        let (width, height) = ((size.width * scale).round() as usize, (size.height * scale).round() as usize);
        if width == 0 || height == 0 {
            return;
        }
        let space = CGColorSpace::new_device_rgb();
        // SAFETY: Core Graphics makes the room itself, for these sizes.
        let context = unsafe {
            CGBitmapContextCreate(std::ptr::null_mut(), width, height, 8, 0, space.as_deref(), CGImageAlphaInfo::PremultipliedLast.0)
        };
        let Some(context) = context else { return };
        CGContext::scale_ctm(Some(&context), scale.into(), scale.into());
        let picture = Picture { context, size };
        draw(&picture);
        let Some(image) = CGBitmapContextCreateImage(Some(&picture.context)) else { return };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.layer.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(size.width.into(), size.height.into())));
        self.layer.setContentsScale(scale.into());
        // SAFETY: an image is what it takes.
        unsafe { self.layer.setContents(Some(&*CFRetained::as_ptr(&image).as_ptr().cast::<AnyObject>())) };
        CATransaction::commit();
    }
}

impl Picture {
    fn cg(&self, rect: Rect) -> CGRect {
        let y = self.size.height - rect.y - rect.height;
        CGRect::new(CGPoint::new(rect.x.into(), y.into()), CGSize::new(rect.width.into(), rect.height.into()))
    }

    fn color(&self, [r, g, b, a]: Color) {
        CGContext::set_rgb_fill_color(Some(&self.context), r, g, b, a);
    }

    pub fn rect(&self, rect: Rect, color: Color) {
        self.color(color);
        CGContext::fill_rect(Some(&self.context), self.cg(rect));
    }

    pub fn disc(&self, at: Point, radius: f32, color: Color) {
        self.color(color);
        let rect = Rect::new(at.x - radius, at.y - radius, radius * 2.0, radius * 2.0);
        CGContext::fill_ellipse_in_rect(Some(&self.context), self.cg(rect));
    }

    /// `at` is the left end of its baseline.
    pub fn text(&self, text: &str, at: Point, size: f64, color: Color) {
        self.color(color);
        CGContext::set_text_position(Some(&self.context), at.x.into(), (self.size.height - at.y).into());
        // SAFETY: a live context.
        unsafe { line_of(text, size).draw(&self.context) };
    }
}
