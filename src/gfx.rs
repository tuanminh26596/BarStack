//! Direct2D drawing into DirectComposition surfaces. Open/close motion is handed to the compositor as an animation
//! curve, so it runs at the monitor's refresh rate without this process drawing a single extra frame.
use crate::icons::Pixels;
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND},
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::*,
            Direct3D11::*,
            DirectComposition::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
        },
    },
    core::*,
};
use windows_numerics::{Matrix3x2, Vector2};

pub struct Gfx {
    d3d: ID3D11Device,
    pub ctx: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    dcomp: IDCompositionDevice,
    fonts: Fonts,
}

struct Fonts {
    dw: IDWriteFactory,
    label: IDWriteTextFormat,
    title: IDWriteTextFormat,
    letters: IDWriteTextFormat,
    glyph: IDWriteTextFormat,
}

#[derive(Clone, Copy)]
pub enum Font {
    Label,
    Title,
    Hint,
    Glyph,
    Letters(f32),
}

pub struct Surface {
    swap: IDXGISwapChain1,
    bitmap: Option<ID2D1Bitmap1>,
    visual: IDCompositionVisual,
    _target: IDCompositionTarget,
    size: (u32, u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct R {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl R {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> R {
        R { x, y, w, h }
    }
    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn grow(&self, d: f32) -> R {
        R::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

#[derive(Clone, Copy)]
pub struct Color(pub u32, pub f32);

fn bitmap_props(options: D2D1_BITMAP_OPTIONS) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: options,
        ..Default::default()
    }
}

impl Gfx {
    pub fn new(driver: D3D_DRIVER_TYPE) -> Result<Gfx> {
        unsafe {
            let mut d3d = None;
            D3D11CreateDevice(None, driver, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d3d), None, None)?;
            let d3d: ID3D11Device = d3d.unwrap();
            let dxgi: IDXGIDevice = d3d.cast()?;
            let ctx = D2D1CreateDevice(&dxgi, None)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = ctx.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            Ok(Gfx { dcomp: DCompositionCreateDevice(&dxgi)?, fonts: Fonts::new()?, d3d, ctx, brush })
        }
    }

    pub fn surface(&self, hwnd: HWND, w: u32, h: u32) -> Result<Surface> {
        unsafe {
            let dxgi: IDXGIDevice = self.d3d.cast()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swap = factory.CreateSwapChainForComposition(&self.d3d, &desc, None)?;
            // One queued frame at most, so a dragged icon stays under the cursor.
            self.d3d.cast::<IDXGIDevice1>()?.SetMaximumFrameLatency(1)?;
            let target = self.dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = self.dcomp.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            self.dcomp.Commit()?;
            Ok(Surface { swap, bitmap: None, visual, _target: target, size: (w, h) })
        }
    }

    /// `vsync` paces an animation; a single frame is presented at once.
    pub fn render(&self, s: &mut Surface, w: u32, h: u32, scale: f32, vsync: bool, draw: impl FnOnce(&Gfx)) -> Result<()> {
        unsafe {
            if s.size != (w, h) {
                self.ctx.SetTarget(None);
                s.bitmap = None;
                s.swap.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
                s.size = (w, h);
            }
            if s.bitmap.is_none() {
                let buf: IDXGISurface = s.swap.GetBuffer(0)?;
                s.bitmap = Some(self.ctx.CreateBitmapFromDxgiSurface(&buf, Some(&bitmap_props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW)))?);
            }
            self.paint(s.bitmap.as_ref().unwrap(), scale, draw)?;
            s.swap.Present(vsync as u32, DXGI_PRESENT(0)).ok()
        }
    }

    fn paint(&self, target: &ID2D1Bitmap1, scale: f32, draw: impl FnOnce(&Gfx)) -> Result<()> {
        unsafe {
            self.ctx.SetTarget(target);
            self.ctx.BeginDraw();
            self.ctx.SetTransform(&Matrix3x2::scale(scale, scale));
            self.ctx.Clear(None);
            draw(self);
            let r = self.ctx.EndDraw(None, None);
            self.ctx.SetTarget(None);
            r
        }
    }

    pub fn offscreen(&self, w: u32, h: u32, scale: f32, draw: impl FnOnce(&Gfx)) -> Result<Pixels> {
        unsafe {
            let size = D2D_SIZE_U { width: w, height: h };
            let target = self.ctx.CreateBitmap(size, None, 0, &bitmap_props(D2D1_BITMAP_OPTIONS_TARGET))?;
            self.paint(&target, scale, draw)?;
            let copy = self.ctx.CreateBitmap(size, None, 0, &bitmap_props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW))?;
            copy.CopyFromBitmap(None, &target, None)?;
            let map = copy.Map(D2D1_MAP_OPTIONS_READ)?;
            let mut data = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h {
                data.extend_from_slice(std::slice::from_raw_parts(map.bits.add((y * map.pitch) as usize), (w * 4) as usize));
            }
            copy.Unmap()?;
            Ok(Pixels { w, h, data })
        }
    }

    pub fn bitmap(&self, p: &Pixels) -> Result<ID2D1Bitmap1> {
        let size = D2D_SIZE_U { width: p.w, height: p.h };
        unsafe { self.ctx.CreateBitmap(size, Some(p.data.as_ptr() as _), p.w * 4, &bitmap_props(D2D1_BITMAP_OPTIONS_NONE)) }
    }

    /// Ease-out slide and fade, played by the compositor. `from`/`to` are (vertical offset in pixels, opacity).
    pub fn animate(&self, s: &Surface, from: (f32, f32), to: (f32, f32), secs: f64) -> Result<()> {
        unsafe {
            let curve = |a: f32, b: f32| -> Result<IDCompositionAnimation> {
                let (d, t) = (b - a, secs as f32);
                let anim = self.dcomp.CreateAnimation()?;
                anim.AddCubic(0.0, a, 3.0 * d / t, -3.0 * d / (t * t), d / (t * t * t))?;
                anim.End(secs, b)?;
                Ok(anim)
            };
            s.visual.SetOffsetY(&curve(from.0, to.0)?)?;
            let fx = self.dcomp.CreateEffectGroup()?;
            fx.SetOpacity(&curve(from.1, to.1)?)?;
            s.visual.SetEffect(&fx)?;
            self.dcomp.Commit()
        }
    }

    pub fn trim(&self) {
        if let Ok(d) = self.d3d.cast::<IDXGIDevice3>() {
            unsafe { d.Trim() };
        }
    }

    fn color(&self, c: Color) -> &ID2D1SolidColorBrush {
        let ch = |s: u32| ((c.0 >> s) & 255) as f32 / 255.0;
        unsafe { self.brush.SetColor(&D2D1_COLOR_F { r: ch(16), g: ch(8), b: ch(0), a: c.1 }) };
        &self.brush
    }

    pub fn fill(&self, r: R, radius: f32, c: Color) {
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.ctx.FillRoundedRectangle(&rr, self.color(c)) };
    }

    pub fn stroke(&self, r: R, radius: f32, c: Color, width: f32) {
        let rr = D2D1_ROUNDED_RECT { rect: r.grow(-width / 2.0).d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.ctx.DrawRoundedRectangle(&rr, self.color(c), width, None) };
    }

    pub fn image(&self, bmp: &ID2D1Bitmap1, r: R, opacity: f32) {
        // Keep the picture's own proportions inside the square.
        let s = unsafe { bmp.GetSize() };
        let k = (r.w / s.width).min(r.h / s.height);
        let (w, h) = (s.width * k, s.height * k);
        let r = R::new(r.x + (r.w - w) / 2.0, r.y + (r.h - h) / 2.0, w, h).d2d();
        unsafe { self.ctx.DrawBitmap(bmp, Some(&r), opacity, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None) };
    }

    pub fn text(&self, s: &str, font: Font, r: R, c: Color) {
        let f = &self.fonts;
        let format = match font {
            Font::Label => &f.label,
            Font::Title | Font::Hint => &f.title,
            Font::Glyph => &f.glyph,
            Font::Letters(_) => &f.letters,
        };
        unsafe {
            let wide: Vec<u16> = s.encode_utf16().collect();
            let Ok(layout) = f.dw.CreateTextLayout(&wide, format, r.w, r.h) else { return };
            let all = DWRITE_TEXT_RANGE { startPosition: 0, length: wide.len() as u32 };
            if let Font::Letters(size) = font {
                let _ = layout.SetFontSize(size, all);
            }
            if let Font::Hint = font {
                let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT_NORMAL, all);
                let _ = layout.SetFontSize(12.0, all);
            }
            self.ctx.DrawTextLayout(Vector2 { X: r.x, Y: r.y }, &layout, self.color(c), D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
    }

    pub fn transform(&self, m: Matrix3x2) -> Matrix3x2 {
        let mut old = Matrix3x2::default();
        unsafe {
            self.ctx.GetTransform(&mut old);
            self.ctx.SetTransform(&(m * old));
        }
        old
    }

    pub fn clip(&self, r: R) {
        unsafe { self.ctx.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED) };
    }

    pub fn unclip(&self) {
        unsafe { self.ctx.PopAxisAlignedClip() };
    }
}

impl Fonts {
    fn new() -> Result<Fonts> {
        unsafe {
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let make = |family: PCWSTR, weight, size, align, valign, wrap| -> Result<IDWriteTextFormat> {
                let f = dw.CreateTextFormat(family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("vi-vn"))?;
                f.SetTextAlignment(align)?;
                f.SetParagraphAlignment(valign)?;
                f.SetWordWrapping(wrap)?;
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
                f.SetTrimming(&trim, &dw.CreateEllipsisTrimmingSign(&f)?)?;
                Ok(f)
            };
            let ui = w!("Segoe UI Variable Text");
            let (mid, near) = (DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            let one_line = DWRITE_WORD_WRAPPING_NO_WRAP;
            Ok(Fonts {
                label: make(ui, DWRITE_FONT_WEIGHT_NORMAL, 12.0, DWRITE_TEXT_ALIGNMENT_CENTER, near, DWRITE_WORD_WRAPPING_WRAP)?,
                title: make(ui, DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.0, DWRITE_TEXT_ALIGNMENT_LEADING, mid, one_line)?,
                letters: make(ui, DWRITE_FONT_WEIGHT_SEMI_BOLD, 16.0, DWRITE_TEXT_ALIGNMENT_CENTER, mid, one_line)?,
                glyph: make(w!("Segoe Fluent Icons"), DWRITE_FONT_WEIGHT_NORMAL, 14.0, DWRITE_TEXT_ALIGNMENT_CENTER, mid, one_line)?,
                dw,
            })
        }
    }
}
