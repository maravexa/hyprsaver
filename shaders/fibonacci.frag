#version 320 es
precision highp float;

// Fibonacci construction in a 610 × 377 rectangle. Each square carries
// one quarter-circle. Adjacent arcs share an endpoint and tangent.
uniform float u_time;
uniform vec2 u_resolution;

void main() {
    float t = u_time * u_speed_scale;
    vec2 pixel = gl_FragCoord.xy - 0.5 * u_resolution;
    if (u_resolution.y > u_resolution.x) pixel = vec2(pixel.y, -pixel.x);
    vec2 viewport = vec2(max(u_resolution.x, u_resolution.y),
                         min(u_resolution.x, u_resolution.y));
    float unit = max(610.0 / viewport.x, 377.0 / viewport.y)
                 * (1.12 + 0.035 * cos(t * 0.12)) / u_zoom_scale;
    float tilt = 0.10 * sin(t * 0.09);
    vec2 p = mat2(cos(tilt), sin(tilt), -sin(tilt), cos(tilt)) * pixel * unit
             + vec2(-136.0, 84.5);

    float distanceToArc = 1e5;
    float distanceToRule = 1e5;
    vec2 nearestDirection = vec2(1.0, 0.0);
    float quarter = 0.0;
    vec2 center = vec2(0.0);
    vec2 axis = vec2(1.0, 0.0);
    float radius = 1.0;
    float nextRadius = 1.0;
    for (int i = 0; i < 14; ++i) {
        vec2 tangent = vec2(-axis.y, axis.x);
        vec2 local = vec2(dot(p - center, axis), dot(p - center, tangent));
        // Project onto the first-quadrant arc, clamping to the closer tip
        // when the radial projection falls outside the quarter-circle.
        vec2 direction = local.x > local.y ? vec2(1.0, 0.0) : vec2(0.0, 1.0);
        if (min(local.x, local.y) > 0.0) direction = normalize(local);
        float dist = length(local - radius * direction);
        if (dist < distanceToArc) {
            distanceToArc = dist;
            nearestDirection = direction;
            quarter = float(i);
        }
        vec2 box = abs(local - 0.5 * radius) - 0.5 * radius;
        float edge = length(max(box, 0.0)) + min(max(box.x, box.y), 0.0);
        distanceToRule = min(distanceToRule, abs(edge));

        center += (radius - nextRadius) * tangent;
        axis = tangent;
        float sum = radius + nextRadius;
        radius = nextRadius;
        nextRadius = sum;
    }

    // A travelling crest runs along the fluted ribbon. Quarter-turn
    // coordinates agree at each join, including when the radius changes.
    float along = quarter + atan(nearestDirection.y, nearestDirection.x) * 0.63661977;
    float wave = 0.5 + 0.5 * cos(along * 2.2 - t * 0.8);
    float hue = 0.5 + 0.45 * cos(along * 0.83 - t * 0.17);
    vec3 ink = palette(hue);
    float width = max(0.85 * unit, 0.054 * length(p));
    float aa = 0.65 * unit;
    float ribbon = 1.0 - smoothstep(width - aa, width + aa, distanceToArc);
    float flute = distanceToArc / width;
    float highlight = exp(-14.0 * abs(flute - 0.71));
    float bloom = exp(-distanceToArc / (width * 1.75));
    float rule = exp(-distanceToRule / max(unit * 0.8, 0.3));
    vec3 col = vec3(0.012, 0.015, 0.022) + palette(0.18) * (0.022 + 0.115 * rule);
    col += ink * (0.22 * bloom + ribbon * (0.44 + 0.58 * wave));
    col += mix(ink, vec3(1.0), 0.58) * ribbon * (0.23 + 0.67 * wave) * highlight;
    fragColor = vec4(1.0 - exp(-1.6 * col), 1.0);
}
