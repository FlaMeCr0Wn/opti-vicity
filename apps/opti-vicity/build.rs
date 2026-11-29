//! The launcher's resources: its icon (drawn here, so the repository holds no
//! binary file), the manifest (common controls 6, so the controls look like
//! Windows 10/11 ones, and DPI awareness) and the version block, compiled with
//! the Windows SDK's `rc.exe`; and the build label (the commit).

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    label();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let Some(rc) = find_rc() else {
        println!(
            "cargo:warning=rc.exe not found (Windows SDK): the launcher gets no icon and old-style controls"
        );
        return;
    };
    // The app's icon: `assets/icon.ico` when there is one (the opti vicity
    // mark, white on clear), else the emblem drawn here.
    let own = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join("icon.ico");
    println!("cargo:rerun-if-changed={}", own.display());
    match std::fs::read(&own) {
        Ok(bytes) => std::fs::write(out.join("opti.ico"), bytes).expect("icon"),
        Err(_) => std::fs::write(out.join("opti.ico"), icon(&[16, 24, 32, 48, 64, 256])).expect("icon"),
    }
    std::fs::write(out.join("opti.manifest"), MANIFEST).expect("manifest");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".into());
    let nums: Vec<u32> = version
        .split('.')
        .map(|p| p.parse().unwrap_or(0))
        .chain(std::iter::repeat(0))
        .take(4)
        .collect();
    let script = format!(
        r#"1 ICON "{ico}"
1 24 "{manifest}"
1 VERSIONINFO
FILEVERSION {a},{b},{c},{d}
PRODUCTVERSION {a},{b},{c},{d}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "opti-vicity launcher"
      VALUE "ProductName", "opti-vicity"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
      VALUE "OriginalFilename", "opti-vicity.exe"
      VALUE "LegalCopyright", "GPL-3.0-or-later"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        ico = escaped(&out.join("opti.ico")),
        manifest = escaped(&out.join("opti.manifest")),
        a = nums[0],
        b = nums[1],
        c = nums[2],
        d = nums[3],
    );
    let rc_file = out.join("opti.rc");
    std::fs::write(&rc_file, script).expect("rc script");
    let res = out.join("opti.res");
    let status = std::process::Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&rc_file)
        .status();
    match status {
        Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", res.display()),
        other => println!("cargo:warning=rc.exe failed ({other:?}): the launcher gets no icon"),
    }
}

/// The short commit, shown in the launcher.
fn label() {
    let root =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default()).join("../..");
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    let commit = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=OPTI_BUILD={commit}");
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]).map(PathBuf::from) {
        let branch = git(&["symbolic-ref", "-q", "HEAD"]).map(|r| dir.join(r));
        for path in [
            Some(dir.join("HEAD")),
            branch,
            Some(dir.join("packed-refs")),
        ]
        .into_iter()
        .flatten()
        {
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
}

fn escaped(path: &Path) -> String {
    path.display().to_string().replace('\\', "\\\\")
}

/// `rc.exe`: `RC` if set, else the newest x64 one in the Windows 10/11 SDK.
fn find_rc() -> Option<PathBuf> {
    if let Some(rc) = std::env::var_os("RC") {
        return Some(PathBuf::from(rc));
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut found: Vec<PathBuf> = std::fs::read_dir(&kits)
        .ok()?
        .flatten()
        .map(|e| e.path().join(r"x64\rc.exe"))
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found.pop()
}

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="opti-vicity.launcher" version="1.0.0.0" processorArchitecture="*"/>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
        processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true</dpiAware>
    </windowsSettings>
  </application>
</assembly>
"#;

/// The icon: the brand emblem (`docs/brand/opti-vicity-icon.svg`, drawn in
/// `render`), at each size, as 32-bit BMP entries.
fn icon(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| bmp_entry(s, &render(s))).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&s, image) in sizes.iter().zip(&images) {
        let side = if s >= 256 { 0 } else { s as u8 };
        out.extend_from_slice(&[side, side, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(image.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += image.len() as u32;
    }
    for image in images {
        out.extend_from_slice(&image);
    }
    out
}

type P = (f32, f32);
type Rgb = [f32; 3];

/// A cubic Bézier as `n` + 1 points.
fn cubic(p0: P, p1: P, p2: P, p3: P, n: usize) -> Vec<P> {
    (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            (a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0, a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1)
        })
        .collect()
}

/// The frond of `docs/brand/opti-vicity-icon.svg`: its rib, then the
/// leaflets' points back to the stem.
fn frond() -> Vec<P> {
    const LEAFLETS: [P; 31] = [
        (57.0, 3.0), (59.0, 10.0), (54.0, 1.5), (53.0, 10.0), (51.0, 0.0), (48.0, 9.0), (46.0, -1.5),
        (43.0, 8.0), (41.0, -3.0), (38.0, 7.0), (37.0, -4.5), (33.0, 6.0), (33.0, -5.5), (29.0, 6.0),
        (29.0, -6.2), (25.0, 5.5), (25.0, -6.4), (21.0, 5.0), (21.0, -6.0), (17.0, 4.0), (17.0, -5.5),
        (13.0, 3.5), (13.0, -4.8), (9.0, 3.0), (9.0, -3.8), (5.0, 2.5), (5.0, -2.5), (2.0, 2.0),
        (1.0, 1.0), (0.5, 0.5), (0.0, 0.0),
    ];
    let mut points = cubic((0.0, 0.0), (16.0, -9.0), (38.0, -11.0), (62.0, 6.0), 16);
    points.extend_from_slice(&LEAFLETS);
    points
}

/// The trunk as an outline, a little thinner at the top.
fn trunk() -> Vec<P> {
    let spine = cubic((0.0, 0.0), (-2.0, -30.0), (4.0, -62.0), (22.0, -92.0), 20);
    let (mut left, mut right) = (Vec::new(), Vec::new());
    for (i, &(x, y)) in spine.iter().enumerate() {
        let (a, b) = (spine[i.saturating_sub(1)], spine[(i + 1).min(spine.len() - 1)]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = (dx * dx + dy * dy).sqrt().max(1e-6);
        let half = 4.6 - 1.4 * i as f32 / 20.0;
        let (nx, ny) = (-dy / len * half, dx / len * half);
        left.push((x + nx, y + ny));
        right.push((x - nx, y - ny));
    }
    right.reverse();
    left.extend(right);
    left
}

/// One palm placed at `at` (the trunk's foot), mirrored or not: its outlines
/// and its coconuts (centre, radius).
fn palm(at: P, mirror: bool, scale: f32) -> (Vec<Vec<P>>, Vec<(P, f32)>) {
    // (mirrored, degrees, size): the SVG's `<use>`s, back ones first.
    const FRONDS: [(bool, f32, f32); 11] = [
        (false, -62.0, 0.62), (true, -60.0, 0.6), (false, -100.0, 0.5), (false, -24.0, 0.9),
        (false, 10.0, 1.0), (false, 40.0, 0.92), (false, 72.0, 0.74), (true, -22.0, 0.88),
        (true, 12.0, 1.0), (true, 42.0, 0.9), (true, 74.0, 0.72),
    ];
    let place = |(x, y): P| (at.0 + if mirror { -x } else { x } * scale, at.1 + y * scale);
    let mut outlines: Vec<Vec<P>> = vec![trunk().into_iter().map(place).collect()];
    let shape = frond();
    for (m, degrees, k) in FRONDS {
        let (sin, cos) = degrees.to_radians().sin_cos();
        outlines.push(
            shape
                .iter()
                .map(|&(x, y)| {
                    let (x, y) = (x * k, y * k);
                    let (x, y) = (x * cos - y * sin, x * sin + y * cos);
                    place((if m { -x } else { x } + 22.0, y - 92.0))
                })
                .collect(),
        );
    }
    let nuts = [((-3.0, 4.0), 3.2), ((3.0, 5.0), 3.2), ((0.0, 8.5), 2.8), ((0.0, 0.0), 4.5)]
        .map(|((x, y), r)| (place((x + 22.0, y - 92.0)), r * scale))
        .to_vec();
    (outlines, nuts)
}

/// Non-zero winding.
fn inside(p: P, poly: &[P]) -> bool {
    let mut winding = 0;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        let cross = (b.0 - a.0) * (p.1 - a.1) - (p.0 - a.0) * (b.1 - a.1);
        if a.1 <= p.1 {
            if b.1 > p.1 && cross > 0.0 {
                winding += 1;
            }
        } else if b.1 <= p.1 && cross < 0.0 {
            winding -= 1;
        }
    }
    winding != 0
}

fn hex(c: u32) -> Rgb {
    [(c >> 16) as f32, ((c >> 8) & 0xff) as f32, (c & 0xff) as f32]
}

fn lerp(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// `stops` (offset, colour) at `t`.
fn gradient(stops: &[(f32, u32)], t: f32) -> Rgb {
    let t = t.clamp(stops[0].0, stops[stops.len() - 1].0);
    for w in stops.windows(2) {
        if t <= w[1].0 {
            return lerp(hex(w[0].1), hex(w[1].1), (t - w[0].0) / (w[1].0 - w[0].0).max(1e-6));
        }
    }
    hex(stops[stops.len() - 1].1)
}

/// The icon (`docs/brand/opti-vicity-icon.svg`) at `size`, 4x4 samples a
/// pixel; RGBA, top row first. Below 48 pixels the palms are left out (a
/// smudge at that size): the sun on the sea alone.
fn render(size: u32) -> Vec<u8> {
    const SS: u32 = 4;
    const HORIZON: f32 = 184.0;
    let palms = if size >= 48 {
        let (mut a, mut nuts) = palm((60.0, 188.0), true, 0.95);
        let (b, more) = palm((196.0, 188.0), false, 0.95);
        a.extend(b);
        nuts.extend(more);
        let boxes: Vec<(f32, f32, f32, f32)> = a
            .iter()
            .map(|o| {
                o.iter().fold((f32::MAX, f32::MAX, f32::MIN, f32::MIN), |(x0, y0, x1, y1), &(x, y)| {
                    (x0.min(x), y0.min(y), x1.max(x), y1.max(y))
                })
            })
            .collect();
        Some((a, boxes, nuts))
    } else {
        None
    };
    // Thin stripes and reflections vanish when small: thicker there.
    let thick = if size < 48 { 1.8 } else { 1.0 };
    let color = |x: f32, y: f32| -> Option<Rgb> {
        // The rounded square (rx 56 of 256).
        let r = 56.0;
        let (cx, cy) = (x.clamp(r, 256.0 - r), y.clamp(r, 256.0 - r));
        if (x - cx).powi(2) + (y - cy).powi(2) > r * r {
            return None;
        }
        let mut c = gradient(&[(0.0, 0x4b2bb0), (0.55, 0xb8449e), (0.75, 0xf07a7f)], y / 256.0);
        let gap = |from: f32, h: f32| y >= from && y < from + h * thick;
        let in_sun = (x - 128.0).powi(2) + (y - 150.0).powi(2) <= 70.0 * 70.0;
        if in_sun && y < HORIZON && !(gap(152.0, 4.0) || gap(162.0, 5.0) || gap(172.0, 6.0)) {
            c = gradient(&[(0.0, 0xffe08a), (0.6, 0xff9a6e), (1.0, 0xff5a8e)], (y - 80.0) / 104.0);
        }
        if y >= HORIZON {
            c = hex(0x24083d);
            let bar = |x0: f32, w: f32, y0: f32, alpha: f32, c: &mut Rgb| {
                if x >= x0 && x < x0 + w && y >= y0 && y < y0 + 4.0 * thick {
                    *c = lerp(*c, hex(0xff7a8e), alpha);
                }
            };
            bar(84.0, 88.0, 194.0, 0.55, &mut c);
            bar(102.0, 52.0, 205.0, 0.35, &mut c);
        }
        if let Some((outlines, boxes, nuts)) = &palms {
            let hit = outlines.iter().zip(boxes).any(|(o, &(x0, y0, x1, y1))| {
                x >= x0 && x <= x1 && y >= y0 && y <= y1 && inside((x, y), o)
            }) || nuts.iter().any(|&((nx, ny), nr)| (x - nx).powi(2) + (y - ny).powi(2) <= nr * nr);
            if hit {
                c = hex(0x1d0733);
            }
        }
        Some(c)
    };
    let unit = 256.0 / size as f32;
    let mut px = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let (mut cover, mut sum) = (0u32, [0.0f32; 3]);
            for sy in 0..SS {
                for sx in 0..SS {
                    let fx = (x as f32 + (sx as f32 + 0.5) / SS as f32) * unit;
                    let fy = (y as f32 + (sy as f32 + 0.5) / SS as f32) * unit;
                    if let Some(c) = color(fx, fy) {
                        cover += 1;
                        for k in 0..3 {
                            sum[k] += c[k];
                        }
                    }
                }
            }
            let i = ((y * size + x) * 4) as usize;
            for k in 0..3 {
                px[i + k] = (sum[k] / cover.max(1) as f32).round() as u8;
            }
            px[i + 3] = (cover * 255 / (SS * SS)) as u8;
        }
    }
    px
}

fn bmp_entry(size: u32, rgba: &[u8]) -> Vec<u8> {
    let mask_row = size.div_ceil(32) * 4;
    let mut out = Vec::new();
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(size as i32).to_le_bytes());
    out.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(size * size * 4 + mask_row * size).to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    for y in (0..size).rev() {
        for x in 0..size {
            let i = ((y * size + x) * 4) as usize;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    out.extend(std::iter::repeat_n(0u8, (mask_row * size) as usize));
    out
}
