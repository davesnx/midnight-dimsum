//! `processImage` of the old JS pipeline: analyse one image, run several
//! transforms, score them. The JSON has the shape the bench UI and
//! `corpus/dataset.json` use (JS field names).

use midnight_dimsum::{
    ChromiumDecision, Features, Job, LumMode, Metrics, Rgb8, Rgba, Scratch, Settings, Transform,
};
use serde_json::{Map, Value, json};

/// Everything `processImage` returns except the pixels, plus the pixels of
/// each result in `ids` order.
pub struct Processed {
    pub json: Value,
    pub pixels: Vec<Vec<u8>>,
}

/// `now` is a millisecond clock (`performance.now` in the browser).
pub fn process_image(
    img: Rgba<'_>,
    settings: &Settings,
    ids: &[Transform],
    area_frac: f64,
    scratch: &mut Scratch,
    now: &dyn Fn() -> f64,
) -> Processed {
    let mut job = Job::new(img, settings, scratch);
    let t0 = now();
    let analysis = job.analyse();
    let chromium = job.chromium();
    let analyse_ms = now() - t0;

    let mut results = Map::new();
    let mut pixels = Vec::with_capacity(ids.len());
    for &id in ids {
        let mut out = vec![0u8; img.data().len()];
        let t1 = now();
        let o = job
            .process(id, &mut out)
            .expect("output sized from the input");
        let ms = now() - t1;
        let mut r = Map::new();
        r.insert("ms".into(), json!(ms));
        if let Some(cap) = o.cap {
            r.insert("cap".into(), json!(cap));
        }
        if let Some(gain) = o.gain {
            r.insert("gain".into(), json!(gain));
        }
        if let Some(note) = &o.note {
            r.insert("note".into(), json!(note.to_string()));
        }
        if id == Transform::Auto {
            r.insert("via".into(), json!(o.applied.id()));
        }
        r.insert("metrics".into(), metrics_json(&job.metrics(area_frac)));
        results.insert(id.id().into(), Value::Object(r));
        pixels.push(out);
    }
    let d = analysis.decision;
    let json = json!({
        "features": features_json(&analysis.features),
        "decision": { "label": d.class.id(), "transform": d.transform.id(), "why": d.reason.to_string() },
        "chromium": chromium_json(&chromium),
        "analyseMs": analyse_ms,
        "results": results,
    });
    Processed { json, pixels }
}

fn chromium_json(c: &ChromiumDecision) -> Value {
    json!({ "invert": c.invert, "why": c.reason.to_string() })
}

/// `features` with the JS keys and order; `cr_*` booleans as 0/1.
pub fn features_json(f: &Features) -> Value {
    let mut m = Map::new();
    let mut put = |k: &str, v: Value| {
        m.insert(k.into(), v);
    };
    let b = |x: bool| json!(u8::from(x));
    put("width", json!(f.width));
    put("height", json!(f.height));
    put("aspect", json!(f.aspect));
    if let Some(c) = &f.chromium {
        put("cr_isColorful", b(c.is_colorful));
        put("cr_colorBucketsRatio", json!(c.color_buckets_ratio));
        put("cr_transparencyRatio", json!(c.transparency_ratio));
        put("cr_backgroundRatio", json!(c.background_ratio));
        put("cr_highLuminanceRatio", json!(c.high_luminance_ratio));
        put("cr_saturatedPixelRatio", json!(c.saturated_pixel_ratio));
        put("cr_chromaticPixelRatio", json!(c.chromatic_pixel_ratio));
    }
    put("cr_invert", b(f.chromium_invert));
    put("prevalentColor", json!(f.prevalent_color));
    put("distinctColors15", json!(f.distinct_colors15));
    put("sharpEdgeFrac", json!(f.sharp_edge_frac));
    put("flatFrac", json!(f.flat_frac));
    put("meanChroma", json!(f.mean_chroma));
    put("meanY", json!(f.mean_y));
    put("p99Y", json!(f.p99_y));
    put("aboveTextFrac", json!(f.above_text_frac));
    put("darkFrac", json!(f.dark_frac));
    put("edgeLightFrac", json!(f.edge_light_frac));
    put("pageFrac", json!(f.page_frac));
    put("paperShare", json!(f.paper_share));
    put("inkFrac", json!(f.ink_frac));
    put("isPage", b(f.is_page));
    put("borderLightFrac", json!(f.border_light_frac));
    Value::Object(m)
}

pub fn metrics_json(m: &Metrics) -> Value {
    json!({
        "p99Y": m.p99_y,
        "meanY": m.mean_y,
        "aboveTextFrac": m.above_text_frac,
        "t1": m.t1,
        "t2": m.t2,
        "glare": m.glare,
        "jump": m.jump,
        "hueErrDeg": m.hue_err_deg,
        "contrastKept": m.contrast_kept,
    })
}

/// Bench settings (JS `Settings`, "#rrggbb" colours); missing keys keep
/// their defaults.
pub fn settings_from_json(v: &Value) -> Result<Settings, String> {
    let mut s = Settings::default();
    let num = |k: &str, d: f64| v.get(k).and_then(Value::as_f64).unwrap_or(d);
    if let Some(bg) = v.get("bg").and_then(Value::as_str) {
        s.bg = parse_hex(bg)?;
    }
    if let Some(text) = v.get("text").and_then(Value::as_str) {
        s.text = parse_hex(text)?;
    }
    s.lum_mode = match v.get("lumMode").and_then(Value::as_str) {
        Some("red") => LumMode::Red,
        _ => LumMode::Y,
    };
    s.k = num("k", s.k);
    s.text_share = num("textShare", s.text_share);
    s.viewport_floor = num("viewportFloor", s.viewport_floor);
    s.knee = num("knee", s.knee);
    s.white = num("white", s.white);
    s.dark_max = num("darkMax", s.dark_max);
    s.white_share = num("whiteShare", s.white_share);
    s.white_knee = num("whiteKnee", s.white_knee);
    s.white_mostly = num("whiteMostly", s.white_mostly);
    Ok(s)
}

/// The bench's defaults and themes, so the UI has one source of truth.
pub fn catalog() -> Value {
    let hex = |c: Rgb8| format!("#{:02x}{:02x}{:02x}", c.0[0], c.0[1], c.0[2]);
    let s = Settings::default();
    let themes: Map<String, Value> = midnight_dimsum::THEMES
        .iter()
        .map(|t| {
            (
                t.id.into(),
                json!({ "name": t.name, "bg": hex(t.bg), "text": hex(t.text) }),
            )
        })
        .collect();
    json!({
        "themes": themes,
        "defaultSettings": {
            "name": midnight_dimsum::THEMES[0].name, "bg": hex(s.bg), "text": hex(s.text), "k": s.k,
            "lumMode": match s.lum_mode { LumMode::Y => "y", LumMode::Red => "red" },
            "textShare": s.text_share, "viewportFloor": s.viewport_floor, "knee": s.knee,
            "white": s.white, "darkMax": s.dark_max, "whiteShare": s.white_share,
            "whiteKnee": s.white_knee, "whiteMostly": s.white_mostly,
        },
        "transforms": Transform::ALL
            .iter()
            .map(|&t| {
                let (name, kind) = transform_label(t);
                json!({ "id": t.id(), "name": name, "kind": kind })
            })
            .collect::<Vec<_>>(),
        "classes": midnight_dimsum::Class::ALL.iter().map(|c| c.id()).collect::<Vec<_>>(),
    })
}

/// Display name and kind ("baseline" or "candidate") in the bench.
pub fn transform_label(t: Transform) -> (&'static str, &'static str) {
    match t {
        Transform::None => ("Original", "baseline"),
        Transform::CssBrightness => ("CSS brightness(.6)", "baseline"),
        Transform::CssInvertHue => ("CSS invert+hue-rotate", "baseline"),
        Transform::ChromiumHsl => ("Chromium HSL invert", "baseline"),
        Transform::InvertRange => ("L_r invert to page", "candidate"),
        Transform::Rolloff => ("Highlight roll-off", "candidate"),
        Transform::Matte => ("Page matte", "candidate"),
        Transform::Auto => ("Auto (rules v0)", "candidate"),
        Transform::Night => ("Night (algo v1)", "candidate"),
        Transform::Whites => ("Dim whites (v2)", "candidate"),
        Transform::TextInvert => ("Invert text + dim (v3)", "candidate"),
        Transform::TextInvertNoCap => ("v3 without photo channel cap", "candidate"),
    }
}

pub fn parse_hex(hex: &str) -> Result<Rgb8, String> {
    let h = hex.strip_prefix('#').unwrap_or(hex);
    let bad = || format!("bad colour {hex}");
    if h.len() != 6 {
        return Err(bad());
    }
    let byte = |i: usize| {
        h.get(i..i + 2)
            .and_then(|s| u8::from_str_radix(s, 16).ok())
            .ok_or_else(bad)
    };
    Ok(Rgb8([byte(0)?, byte(2)?, byte(4)?]))
}

pub fn transforms_from_ids(ids: &str) -> Result<Vec<Transform>, String> {
    ids.split(',')
        .filter(|s| !s.is_empty())
        .map(|id| Transform::from_id(id).ok_or_else(|| format!("unknown transform {id}")))
        .collect()
}
