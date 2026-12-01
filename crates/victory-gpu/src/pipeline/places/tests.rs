//! The list without a card (ported with the module from Leonida Continued;
//! its tests on the card, in processes of their own, are not carried here).

use super::*;


/// The sampler `text` names: its bias in eighths of a level, then `p` for
/// point filters (levels stay blended), `w` for wrapped addresses (else
/// clamped) and `v` for another register and space and the pixel stage alone. For
/// the list alone (the test pipelines read the bias back and do not
/// compare): `x` the bias below zero, `a` anisotropic, `c` comparing, `n`
/// the least of its texels, `b` a white border, `m` mirrored, `l` levels
/// 1.5 to 3.25 only.
fn sampler(text: &str, register: u32, pixel: bool) -> D3D12_STATIC_SAMPLER_DESC {
    let digits = text.trim_end_matches(|c: char| !c.is_ascii_digit());
    let has = |c| text[digits.len()..].contains(c);
    let address = match () {
        () if has('w') => D3D12_TEXTURE_ADDRESS_MODE_WRAP,
        () if has('b') => D3D12_TEXTURE_ADDRESS_MODE_BORDER,
        () if has('m') => D3D12_TEXTURE_ADDRESS_MODE_MIRROR,
        () => D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
    };
    let bias = digits.parse::<u32>().expect("eighths of a level") as f32 / 8.0;
    D3D12_STATIC_SAMPLER_DESC {
        Filter: match () {
            () if has('a') => D3D12_FILTER_ANISOTROPIC,
            () if has('c') && has('p') => D3D12_FILTER_COMPARISON_MIN_MAG_MIP_POINT,
            () if has('c') => D3D12_FILTER_COMPARISON_MIN_MAG_LINEAR_MIP_POINT,
            () if has('n') => D3D12_FILTER_MINIMUM_MIN_MAG_MIP_LINEAR,
            () if has('p') => D3D12_FILTER_MIN_MAG_POINT_MIP_LINEAR,
            () => D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        },
        AddressU: address,
        AddressV: address,
        AddressW: address,
        MipLODBias: if has('x') { -bias } else { bias },
        MaxAnisotropy: if has('a') { 16 } else { 1 },
        // As the title's immediate samplers have it when they do not compare.
        ComparisonFunc: if has('c') && has('x') {
            D3D12_COMPARISON_FUNC_GREATER
        } else {
            D3D12_COMPARISON_FUNC_LESS_EQUAL
        },
        BorderColor: if has('b') {
            D3D12_STATIC_BORDER_COLOR_OPAQUE_WHITE
        } else {
            D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK
        },
        MinLOD: if has('l') { 1.5 } else { 0.0 },
        MaxLOD: if has('l') { 3.25 } else { 1000.0 },
        ShaderRegister: if has('v') { 3 } else { register },
        RegisterSpace: if has('v') { 7 } else { 0 },
        ShaderVisibility: if pixel || has('v') {
            D3D12_SHADER_VISIBILITY_PIXEL
        } else {
            D3D12_SHADER_VISIBILITY_ALL
        },
    }
}

/// `1,2p,7-9`: the samplers named, `a-b` for each from a to b.
fn samplers(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for part in text.split(',').filter(|p| !p.is_empty()) {
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b): (u32, u32) = (a.parse().unwrap(), b.parse().unwrap());
                assert!(a <= b, "{part}");
                names.extend((a..=b).map(|k| k.to_string()));
            }
            None => names.push(part.to_owned()),
        }
    }
    names
}

fn listed(text: &str) -> Vec<Sampler> {
    samplers(text)
        .iter()
        .map(|s| Sampler::of(&sampler(s, 0, false)))
        .collect()
}

#[test]
fn a_line_is_a_sampler_only_when_whole() {
    let s = Sampler::of(&sampler("5p", 2, true));
    let line = s.line();
    assert_eq!(line.len(), 10 * 8 + 9);
    assert_eq!(Sampler::parse(&line), Some(s));
    // Register, space and visibility are not the sampler's.
    assert_eq!(s, Sampler::of(&sampler("5p", 7, false)));
    assert_ne!(s, Sampler::of(&sampler("5", 2, true)));
    assert_ne!(s, Sampler::of(&sampler("5pw", 2, true)));
    // A run that ended while writing left a part of a line.
    for cut in 0..line.len() {
        assert_eq!(
            Sampler::parse(&line[..cut]),
            None,
            "{cut} characters of a line"
        );
    }
    assert_eq!(Sampler::parse(&format!("{line} 00000000")), None);
    assert_eq!(Sampler::parse(&line.replace('0', "g")), None);
    // The description made from it is the one it was made from.
    assert_eq!(Sampler::of(&s.desc()), s);
    assert!(!s.compares());
    let mut compares = sampler("5p", 0, false);
    compares.Filter = D3D12_FILTER_COMPARISON_MIN_MAG_LINEAR_MIP_POINT;
    assert!(Sampler::of(&compares).compares());
    compares.Filter = D3D12_FILTER_MINIMUM_MIN_MAG_MIP_LINEAR;
    assert!(!Sampler::of(&compares).compares());
}

fn file(id: &str, samplers: &[Sampler]) -> String {
    let mut text = format!("{HEAD}{id}\n");
    for s in samplers {
        text.push_str(&s.line());
        text.push('\n');
    }
    text
}

#[test]
fn the_list_names_places_by_what_comes_before() {
    let all = listed("1,2p,3w,4,5p");
    let list = List::parse(&file("00aa", &all)).expect("a list");
    assert_eq!(list.samplers, all);
    let key = |list: &List, of: &str| list.key(listed(of).into_iter());
    // The last of a pipeline's samplers names it, in whatever order it has them.
    assert_eq!(key(&list, "3w,1"), key(&list, "1,3w"));
    assert_eq!(key(&list, "3w,1"), key(&list, "3w"));
    assert_ne!(key(&list, "3w"), key(&list, "4"));
    assert_ne!(key(&list, "1"), key(&list, "2p"));
    // No sampler at all: what stands before the first, in an empty list too.
    assert!(List::new("00aa".into()).key(std::iter::empty()).is_ok());
    assert_eq!(
        key(&list, ""),
        List::new("00aa".into()).key(std::iter::empty())
    );
    assert_ne!(key(&list, ""), key(&list, "1"));
    // A sampler that is not in the list: no name, and which one.
    assert_eq!(key(&list, "1,9,5p,8w"), Err(listed("9,8w")));
    // A list that grew names the earlier ones as before.
    let grown = List::parse(&file("00aa", &listed("1,2p,3w,4,5p,9,8w"))).unwrap();
    for of in ["1", "2p,1", "5p,3w"] {
        assert_eq!(key(&list, of), key(&grown, of));
    }
    assert!(key(&grown, "9,1").is_ok());
    // Another order before a sampler, or another list: another name.
    let other = List::parse(&file("00aa", &listed("2p,1,3w,4,5p"))).unwrap();
    assert_ne!(key(&list, "1"), key(&other, "1"));
    assert_ne!(key(&list, "3w"), key(&other, "3w"));
    let anew = List::parse(&file("00ab", &all)).unwrap();
    assert_ne!(key(&list, "1"), key(&anew, "1"));
}

#[test]
fn a_list_is_read_as_far_as_it_is_one() {
    let all = listed("1,2p,3w");
    // Not ours, or of another form: none.
    assert!(List::parse("").is_none());
    assert!(List::parse(&all[0].line()).is_none());
    assert!(List::parse("victory static samplers 2 00aa\n").is_none());
    assert!(List::parse(&format!("{HEAD}\n")).is_none());
    assert!(List::parse(&format!("{HEAD}zz\n")).is_none());
    // Lines twice, cut short or of something else are passed over; the
    // others keep their order.
    let mut text = file("00aa", &all[..2]);
    text.push_str(&all[0].line());
    text.push_str("\nsomething else\n");
    text.push_str(&all[1].line()[..40]);
    text.push('\n');
    text.push_str(&all[2].line());
    let list = List::parse(&text).unwrap();
    assert_eq!(list.samplers, all);
    assert_eq!(
        list.key(all.iter().copied()),
        List::parse(&file("00aa", &all))
            .unwrap()
            .key(all.iter().copied())
    );
    // No more than the table has room for.
    let many: Vec<Sampler> = (0..MOST as u32 + 50)
        .map(|k| {
            let mut d = sampler("0", 0, false);
            d.MinLOD = k as f32 / 256.0;
            Sampler::of(&d)
        })
        .collect();
    assert_eq!(
        List::parse(&file("00aa", &many)).unwrap().samplers.len(),
        MOST
    );
}

#[test]
fn what_uses_the_library_is_named_by_its_use() {
    assert_eq!(Use::Plain.name("abc").as_deref(), Some("abc"));
    assert_eq!(Use::Skip.name("abc"), None);
    let placed = Use::Placed("k1".into()).name("abc").expect("a name");
    assert_ne!(placed, "abc");
    assert_eq!(Some(&placed), Use::Placed("k1".into()).name("abc").as_ref());
    assert_ne!(Some(&placed), Use::Placed("k2".into()).name("abc").as_ref());
    assert_ne!(Some(&placed), Use::Placed("k1".into()).name("abd").as_ref());
}


/// On the software adapter: the check's code compiles with ours, and a
/// plain and a comparing sampler's pipelines run on the probe's textures
/// and write their number (what the check compares, made twice, alike).
#[test]
fn the_probe_runs_on_the_software_adapter() {
    let _turn = crate::indirect::tests::warp_turn();
    let Some(device) = crate::inplace::tests::warp() else {
        eprintln!("no software adapter here: nothing looked at");
        return;
    };
    let probe = Probe::new(&device).expect("the probe");
    let mut compares = sampler("0p", 0, false);
    compares.Filter = D3D12_FILTER_COMPARISON_MIN_MAG_LINEAR_MIP_POINT;
    let mut runs = Vec::new();
    for (n, s) in [FRONT, Sampler::of(&sampler("5w", 0, false)), Sampler::of(&compares), END].iter().enumerate() {
        let source = if s.compares() { COMPARING } else { PLAIN };
        let code = crate::host::compile(&format!("#define NUMBER {}.0\n{source}", n + 1), s!("main"), s!("cs_5_1"))
            .expect("the check's code");
        let root = root(&device, &[s.desc()], false).expect("a root signature");
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            // SAFETY: a borrowed pointer the description never releases.
            pRootSignature: unsafe { std::mem::transmute_copy(&root) },
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        for twice in 0..2 {
            // SAFETY: the description points at live data.
            let pso: ID3D12PipelineState = unsafe { device.CreateComputePipelineState(&desc) }.expect("a pipeline");
            runs.push(Run { root: root.clone(), pso, constants: [((2 * n + twice) * SLOT) as u32, (-s.bias()).to_bits(), 0, 0] });
        }
    }
    let wrote = probe.run(&runs, runs.len()).expect("the probe's run");
    for n in 0..4 {
        let at = |slot: usize| &wrote[slot * SLOT..slot * SLOT + COMPARED];
        assert_eq!(at(2 * n), at(2 * n + 1), "sampler {n}: made twice, read alike");
        assert_eq!(f32::from_bits(wrote[2 * n * SLOT + 12][0]), (n + 1) as f32, "sampler {n}'s number");
    }
    // The plain samplers read levels: not all zeros.
    assert!(wrote[0].iter().chain(&wrote[SLOT]).any(|&w| w != 0));
}

/// On the software adapter: with no runs' library in the folder, Prepare's
/// check stores the probes in an empty library and writes it; a run (here a
/// second start of the same list) then checks every place against them,
/// and a library the driver takes is never written over.
#[test]
fn prepare_stores_the_probes_when_the_runs_have_no_library() {
    use super::super::library::{RunsLibrary, open_runs_library_on};
    let _turn = crate::indirect::tests::warp_turn();
    let Some(device) = crate::inplace::tests::warp() else {
        eprintln!("no software adapter here: nothing looked at");
        return;
    };
    let Ok(device1) = device.cast::<ID3D12Device1>() else { return };
    let dir = tempfile::tempdir().unwrap();
    let places = Places::start(&device, dir.path()).expect("places");
    let runs = open_runs_library_on(&device1, dir.path()).expect("an empty library");
    assert!(matches!(runs, RunsLibrary::Empty(_)));
    let (same, new, list) = places.check_runs(&device, &runs).expect("probes stored");
    assert_eq!((same, new, list.as_str()), (0, 2, places.list.id.as_str()), "FRONT and END");
    drop(runs);
    let file = dir.path().join("host-pipelines.bin");
    let written = std::fs::metadata(&file).expect("the library written");
    let again = Places::start(&device, dir.path()).expect("places again");
    let runs = open_runs_library_on(&device1, dir.path()).expect("the written library");
    assert!(matches!(runs, RunsLibrary::Kept(_)), "the driver takes what Prepare wrote");
    assert_eq!(again.check_runs(&device, &runs).expect("checked"), (2, 0, places.list.id.clone()));
    drop(runs);
    assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), written.modified().unwrap());
}

/// On the software adapter: a runs' library the host takes but with no
/// probe of this list (a new install's first-load session, run before the
/// list was written) gives nothing to compare with; Prepare then writes an
/// empty library with the probes in its place, which a run checks against.
#[test]
fn prepare_writes_the_probes_over_a_runs_library_without_them() {
    use super::super::library::{RunsLibrary, empty_runs_library_on, open_runs_library_on};
    let _turn = crate::indirect::tests::warp_turn();
    let Some(device) = crate::inplace::tests::warp() else {
        eprintln!("no software adapter here: nothing looked at");
        return;
    };
    let Ok(device1) = device.cast::<ID3D12Device1>() else { return };
    let dir = tempfile::tempdir().unwrap();
    let places = Places::start(&device, dir.path()).expect("places");
    // A library with nothing of this list in it, where a run takes it from.
    let RunsLibrary::Empty(blank) = open_runs_library_on(&device1, dir.path()).expect("an empty library") else {
        panic!("no library file yet");
    };
    blank.write().expect("an empty library written");
    drop(blank);
    let runs = open_runs_library_on(&device1, dir.path()).expect("the blank library");
    if !matches!(runs, RunsLibrary::Kept(_)) {
        eprintln!("the driver refuses an empty library: nothing looked at");
        return;
    }
    assert!(matches!(places.check_runs(&device, &runs), Err(Refused::NoneToCompare(2))), "FRONT and END, both new");
    drop(runs);
    let seed = empty_runs_library_on(&device1, dir.path()).expect("an empty one in its place");
    assert_eq!(
        places.check_runs(&device, &RunsLibrary::Empty(seed)).expect("probes stored"),
        (0, 2, places.list.id.clone())
    );
    let again = Places::start(&device, dir.path()).expect("places again");
    let runs = open_runs_library_on(&device1, dir.path()).expect("the written library");
    assert_eq!(again.check_runs(&device, &runs).expect("checked"), (2, 0, places.list.id.clone()));
}
