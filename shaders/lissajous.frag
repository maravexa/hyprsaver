#version 320 es
precision highp float;

// ---------------------------------------------------------------------------
// hyprsaver — lissajous.frag
//
// Three overlapping Lissajous curves with frequency ratios 3:2, 5:4, 7:4.
// For each fragment the minimum distance to each parametric curve is found
// from 96 chords over t ∈ [0, 2π]. A smoothstep edge function
// gives clean anti-aliased hard edges without expensive exp() glow, keeping
// GPU load in the Medium tier. Curves are colored independently through the
// palette, drifting slowly in hue over time. Phase shifts at different rates
// cause the curves to drift and occasionally snap into star patterns.
// Background is black; curve contributions are added.
// ---------------------------------------------------------------------------

uniform float u_time;
uniform vec2  u_resolution;
uniform vec2  u_mouse;
uniform int   u_frame;

// ---------------------------------------------------------------------------
// Lissajous parametric point
// ---------------------------------------------------------------------------
vec2 lissajousPoint(float t, float fx, float fy, float phase) {
    return vec2(sin(fx * t + phase), sin(fy * t));
}

// ---------------------------------------------------------------------------
// Minimum distance from p to one Lissajous curve approximated by N = 96 chords.
// The distance is to the segment between consecutive samples: distance to the
// samples alone leaves gaps wider than the line on the faster curves.
// Squared distance is accumulated inside the loop; sqrt is taken once.
// ---------------------------------------------------------------------------
float distToLissajous(vec2 p, float fx, float fy, float phase) {
    const int   N      = 96;
    const float TWO_PI = 6.28318530718;
    float minD2 = 1.0e9;
    vec2 prev = lissajousPoint(0.0, fx, fy, phase);
    for (int i = 1; i <= N; i++) {
        float t  = float(i) / float(N) * TWO_PI;
        vec2  q  = lissajousPoint(t, fx, fy, phase);
        vec2  ab = q - prev;
        float h  = clamp(dot(p - prev, ab) / max(dot(ab, ab), 1.0e-8), 0.0, 1.0);
        vec2  dv = p - (prev + ab * h);
        minD2 = min(minD2, dot(dv, dv));
        prev = q;
    }
    return sqrt(minD2);
}

// ---------------------------------------------------------------------------

void main() {
    // Normalize to [-1.5, 1.5] coordinate space.
    vec2 uv = (gl_FragCoord.xy - 0.5 * u_resolution.xy) / u_resolution.y * 1.5;

    // Each curve's phase drifts at a distinct rate so they interact over time.
    float phase0 = u_time * u_speed_scale * 0.17;
    float phase1 = u_time * u_speed_scale * 0.11;
    float phase2 = u_time * u_speed_scale * 0.07;

    vec3 col = vec3(0.0);   // black background

    // Hard-edge line width in normalised coords (≈8 px at 1080p).
    const float LINE_WIDTH = 0.024;

    // Curve 0 — frequency ratio 3:2
    float d0 = distToLissajous(uv, 3.0, 2.0, phase0);
    float hue0 = 0.5 + 0.5 * sin(u_time * u_speed_scale * 0.047);
    col += palette(hue0) * (1.0 - smoothstep(0.0, LINE_WIDTH, d0));

    // Curve 1 — frequency ratio 5:4
    float d1 = distToLissajous(uv, 5.0, 4.0, phase1);
    float hue1 = 0.5 + 0.5 * sin(u_time * u_speed_scale * 0.031);
    col += palette(hue1) * (1.0 - smoothstep(0.0, LINE_WIDTH, d1));

    // Curve 2 — frequency ratio 7:4
    float d2 = distToLissajous(uv, 7.0, 4.0, phase2);
    float hue2 = 0.5 + 0.5 * sin(u_time * u_speed_scale * 0.019);
    col += palette(hue2) * (1.0 - smoothstep(0.0, LINE_WIDTH, d2));

    fragColor = vec4(col, 1.0);
}
