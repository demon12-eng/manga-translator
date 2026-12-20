//! AVIF decoding with rav1d, the Rust port of dav1d. The `image` crate would
//! need a C toolchain for this.

use std::{mem::MaybeUninit, ptr::NonNull};

use anyhow::{bail, ensure, Context, Result};
use image::{Rgb, RgbImage};
use rav1d::{
    include::dav1d::{data::Dav1dData, dav1d::Dav1dSettings, picture::Dav1dPicture},
    src::lib::{
        dav1d_close, dav1d_data_create, dav1d_data_unref, dav1d_default_settings, dav1d_get_picture, dav1d_open,
        dav1d_picture_unref, dav1d_send_data,
    },
};

const MAX_PIXELS: u64 = 400_000_000;

pub fn decode(file: &[u8]) -> Result<RgbImage> {
    let avif = avif_parse::read_avif(&mut &file[..]).map_err(|e| anyhow::anyhow!("unsupported AVIF file: {e}"))?;
    let meta = avif.primary_item_metadata().map_err(|e| anyhow::anyhow!("damaged AVIF file: {e}"))?;
    let pixels = meta.max_frame_width.get() as u64 * meta.max_frame_height.get() as u64;
    ensure!(pixels <= MAX_PIXELS, "the AVIF image is too large");
    decode_av1(&avif.primary_item)
}

fn decode_av1(obu: &[u8]) -> Result<RgbImage> {
    ensure!(!obu.is_empty(), "empty AVIF image");
    // SAFETY: this follows dav1d's documented call sequence. Every pointer
    // passed in refers to a live local, `data` holds exactly `obu.len()`
    // bytes, and the picture is read only between `get_picture` succeeding
    // and `picture_unref`.
    unsafe {
        let mut settings = MaybeUninit::<Dav1dSettings>::uninit();
        dav1d_default_settings(NonNull::new_unchecked(settings.as_mut_ptr()));
        let mut settings = settings.assume_init();
        settings.max_frame_delay = 1;
        settings.n_threads = 4;
        let mut ctx = None;
        ensure!(
            dav1d_open(NonNull::new(&mut ctx), NonNull::new(&mut settings)).0 == 0,
            "the AVIF decoder did not start"
        );
        let mut data = Dav1dData::default();
        let buf = dav1d_data_create(NonNull::new(&mut data), obu.len());
        if buf.is_null() {
            dav1d_close(NonNull::new(&mut ctx));
            bail!("not enough memory for the AVIF image");
        }
        std::ptr::copy_nonoverlapping(obu.as_ptr(), buf, obu.len());
        let sent = dav1d_send_data(ctx, NonNull::new(&mut data)).0;
        let mut pic: Dav1dPicture = std::mem::zeroed();
        let mut got = -1;
        if sent == 0 {
            // The first calls can report "try again" while threads finish.
            for _ in 0..4 {
                got = dav1d_get_picture(ctx, NonNull::new(&mut pic)).0;
                if got == 0 {
                    break;
                }
            }
        }
        let out = if got == 0 { to_rgb(&pic) } else { Err(anyhow::anyhow!("damaged AVIF image")) };
        if got == 0 {
            dav1d_picture_unref(NonNull::new(&mut pic));
        }
        dav1d_data_unref(NonNull::new(&mut data));
        dav1d_close(NonNull::new(&mut ctx));
        out
    }
}

/// # Safety
/// `p` must be a picture returned by `dav1d_get_picture` and not yet released.
unsafe fn to_rgb(p: &Dav1dPicture) -> Result<RgbImage> {
    let (w, h, bpc) = (p.p.w as usize, p.p.h as usize, p.p.bpc as usize);
    let seq = p.seq_hdr.context("AVIF image without a header")?;
    // SAFETY: the header lives as long as the picture.
    let seq = unsafe { seq.as_ref() };
    let (full, matrix) = (seq.color_range != 0, seq.mtrx);
    // Layout: 0 = grey, 1 = 4:2:0, 2 = 4:2:2, 3 = 4:4:4.
    let layout = p.p.layout;
    let (sx, sy) = (usize::from(layout == 1 || layout == 2), usize::from(layout == 1));
    let top = ((1u32 << bpc) - 1) as f32;
    let sample = |plane: usize, x: usize, y: usize| -> f32 {
        let Some(base) = p.data[plane] else { return 0.0 };
        let stride = p.stride[plane.min(1)];
        // SAFETY: x and y are inside the plane's dimensions, and rows are
        // `stride` bytes apart.
        unsafe {
            let row = base.as_ptr().cast::<u8>().offset(stride * y as isize);
            if bpc == 8 { *row.add(x) as f32 } else { *row.cast::<u16>().add(x) as f32 }
        }
    };
    let (kr, kb) = match matrix {
        1 => (0.2126, 0.0722),
        9 | 10 => (0.2627, 0.0593),
        _ => (0.299, 0.114),
    };
    let kg = 1.0 - kr - kb;
    let scale = (1u32 << (bpc - 8)) as f32;
    let luma = |v: f32| if full { v / top } else { (v - 16.0 * scale) / (219.0 * scale) };
    let chroma = |v: f32| {
        let mid = 128.0 * scale;
        if full { (v - mid) / top } else { (v - mid) / (224.0 * scale) }
    };
    let byte = |v: f32| (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    Ok(RgbImage::from_fn(w as u32, h as u32, |x, y| {
        let (x, y) = (x as usize, y as usize);
        let l = sample(0, x, y);
        if layout == 0 {
            return Rgb([byte(luma(l)); 3]);
        }
        let (u, v) = (sample(1, x >> sx, y >> sy), sample(2, x >> sx, y >> sy));
        if matrix == 0 {
            // Identity matrix: planes are G, B, R.
            return Rgb([byte(luma(v)), byte(luma(l)), byte(luma(u))]);
        }
        let (l, cb, cr) = (luma(l), chroma(u), chroma(v));
        let r = l + 2.0 * (1.0 - kr) * cr;
        let b = l + 2.0 * (1.0 - kb) * cb;
        Rgb([byte(r), byte((l - kr * r - kb * b) / kg), byte(b)])
    }))
}
