struct ColorUniform {
    // 0 = BT.709 (default), 1 = BT.2020 (HDR10)
    matrix_kind: u32,
    // 0 = Limited Range (Y: 16..235, UV: 16..240), 1 = Full Range (0..255)
    full_range: u32,
    // 0 = SDR (BT.709), 1 = HDR10 PQ (ST.2084) with ACES Filmic Tone Mapping for SDR swapchains
    transfer_fn: u32,
    // 0 = NV12 (8-bit 4:2:0), 1 = P010 (10-bit 4:2:0), 2 = YUV444P (3-plane 4:4:4), 3 = YUV420P (3-plane 4:2:0)
    pixel_layout: u32,
    // Clockwise 90-degree quarter turns: 0 = 0deg, 1 = 90deg CW, 2 = 180deg, 3 = 270deg CW
    rotation_quarter_turns: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var tex_y: texture_2d<f32>;
@group(0) @binding(1) var tex_uv: texture_2d<f32>;
@group(0) @binding(2) var samp_linear: sampler;
@group(0) @binding(3) var<uniform> color_cfg: ColorUniform;
@group(0) @binding(4) var tex_v: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 3.0,  1.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 2.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(2.0, 0.0),
    );
    var out: VsOut;
    out.pos = vec4<f32>(positions[vid], 0.0, 1.0);
    out.uv = uvs[vid];
    return out;
}

// SMPTE ST.2084 (PQ) EOTF: converts normalized PQ [0..1] to linear light (1.0 = 10000 nits)
fn pq_eotf(v: vec3<f32>) -> vec3<f32> {
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let vp = pow(max(v, vec3<f32>(0.0)), vec3<f32>(1.0 / m2));
    let num = max(vp - vec3<f32>(c1), vec3<f32>(0.0));
    let den = vec3<f32>(c2) - vec3<f32>(c3) * vp;
    return pow(num / max(den, vec3<f32>(1e-6)), vec3<f32>(1.0 / m1));
}

// ACES Filmic Tone Mapping for vivid HDR10 -> SDR display presentation (prevents washed-out grey!)
fn aces_tonemap(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn linear_to_srgb(lin: vec3<f32>) -> vec3<f32> {
    let lo = lin * 12.92;
    let hi = 1.055 * pow(max(lin, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, lin <= vec3<f32>(0.0031308));
}

fn rotate_uv(uv: vec2<f32>, quarter_turns: u32) -> vec2<f32> {
    let q = quarter_turns & 3u;
    if (q == 1u) {
        return vec2<f32>(uv.y, 1.0 - uv.x);
    } else if (q == 2u) {
        return vec2<f32>(1.0 - uv.x, 1.0 - uv.y);
    } else if (q == 3u) {
        return vec2<f32>(1.0 - uv.y, uv.x);
    }
    return uv;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = rotate_uv(in.uv, color_cfg.rotation_quarter_turns);
    let y_raw = textureSample(tex_y, samp_linear, uv).r;
    var u_raw: f32;
    var v_raw: f32;

    if (color_cfg.pixel_layout == 2u || color_cfg.pixel_layout == 3u) {
        // 3-plane YUV444P (full-res) or YUV420P (half-res hardware linear filtering — zero CPU interleave!)
        u_raw = textureSample(tex_uv, samp_linear, uv).r;
        v_raw = textureSample(tex_v, samp_linear, uv).r;
    } else {
        // NV12 (8-bit) or P010 (10-bit MSB-aligned R16Unorm/Rg16Unorm)
        let uv_raw = textureSample(tex_uv, samp_linear, uv).rg;
        u_raw = uv_raw.x;
        v_raw = uv_raw.y;
    }

    var y: f32;
    var cb: f32;
    var cr: f32;

    if (color_cfg.full_range == 1u) {
        y = y_raw;
        cb = u_raw - 0.5;
        cr = v_raw - 0.5;
    } else if (color_cfg.pixel_layout == 1u) {
        // 10-bit Limited Range in MSB-aligned P010 (Y: 64..940 / 1023, UV: 64..960 / 1023)
        y = (y_raw - (64.0 / 1023.0)) * (1023.0 / 876.0);
        cb = (u_raw - (512.0 / 1023.0)) * (1023.0 / 896.0);
        cr = (v_raw - (512.0 / 1023.0)) * (1023.0 / 896.0);
    } else {
        // 8-bit ITU-R Limited range normalization (16..235 for Y, 16..240 for Cb/Cr)
        y = (y_raw - (16.0 / 255.0)) * (255.0 / 219.0);
        cb = (u_raw - (128.0 / 255.0)) * (255.0 / 224.0);
        cr = (v_raw - (128.0 / 255.0)) * (255.0 / 224.0);
    }

    var rgb: vec3<f32>;
    if (color_cfg.matrix_kind == 1u) {
        // ITU-R BT.2020 NCL coefficients (Kr = 0.2627, Kb = 0.0593)
        let r = y + 1.4746 * cr;
        let g = y - 0.1645531268 * cb - 0.5713531268 * cr;
        let b = y + 1.8814 * cb;
        rgb = vec3<f32>(r, g, b);
    } else {
        // ITU-R BT.709 coefficients (Kr = 0.2126, Kb = 0.0722) — NEVER BT.601!
        let r = y + 1.5748 * cr;
        let g = y - 0.1873242729 * cb - 0.4681242729 * cr;
        let b = y + 1.8556 * cb;
        rgb = vec3<f32>(r, g, b);
    }

    if (color_cfg.transfer_fn == 1u) {
        // HDR10 ST.2084 PQ -> Linear BT.2020 -> Linear BT.709 -> ACES Filmic -> sRGB SDR
        let lin_2020 = pq_eotf(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0))) * (10000.0 / 203.0);
        let r709 =  1.6605 * lin_2020.r - 0.5876 * lin_2020.g - 0.0728 * lin_2020.b;
        let g709 = -0.1246 * lin_2020.r + 1.1329 * lin_2020.g - 0.0083 * lin_2020.b;
        let b709 = -0.0182 * lin_2020.r - 0.1006 * lin_2020.g + 1.1187 * lin_2020.b;
        let mapped = aces_tonemap(max(vec3<f32>(r709, g709, b709), vec3<f32>(0.0)));
        rgb = linear_to_srgb(mapped);
    }

    return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
