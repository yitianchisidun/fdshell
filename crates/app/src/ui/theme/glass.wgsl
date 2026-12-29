// Adapted for fdshell from heonny/egui-glass, crates/egui_glass/src/glass.wgsl
// https://github.com/heonny/egui-glass/tree/b4ce51265730154bb9a1e8aac4ad99fdd6e8c545
// Uses egui's circular corners, a cropped live texture and edge-only refraction.
// MIT License
//
// Copyright (c) 2026 heonny
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

// Liquid Glass fragment shader. One instance = one rounded rect drawn as a
// full-viewport triangle; egui-wgpu sets the viewport to the callback rect.
// All coordinates are physical pixels (framebuffer space).

struct Uniforms {
    rect_min: vec2<f32>,
    rect_max: vec2<f32>,
    bd_min: vec2<f32>,     // where the full backdrop image is mapped on screen
    bd_max: vec2<f32>,
    tint: vec4<f32>,       // straight alpha
    radius: f32,
    density: f32,          // physical pixels per point
    refraction: f32,       // max edge displacement in px
    edge_width: f32,       // width of the lens zone in px
    specular: f32,
    srgb_out: f32,
    light_dir: vec2<f32>,
    panel: f32,
    opacity: f32,
    navigation: f32,
    speed: f32,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var bd_tex: texture_2d<f32>;
@group(0) @binding(2) var bd_samp: sampler;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    // Full-viewport triangle.
    let x = f32(i32(i & 1u) * 4 - 1);
    let y = f32(i32(i >> 1u) * 4 - 1);
    return vec4<f32>(x, y, 0.0, 1.0);
}

// Euclidean signed distance gives the lens and its highlight the same
// circular tangent as the egui track, including at fractional scales.
fn boundary(pos: vec2<f32>, half: vec2<f32>) -> vec3<f32> {
    let r = min(u.radius,min(half.x,half.y));
    let q = abs(pos) - half + r;
    let v = max(q,vec2<f32>(0.));
    let len = length(v);
    let axis = select(vec2<f32>(0.,1.),vec2<f32>(1.,0.),q.x > q.y);
    let normal = select(axis, v / max(len, 0.0001), len > 0.0001);
    return vec3<f32>(normal * sign(pos), len + min(max(q.x,q.y),0.) - r);
}

fn tap(p: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(bd_tex, bd_samp, (p - u.bd_min) / (u.bd_max - u.bd_min), 0.0).rgb;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// Keep incident colour local. Neutral areas pass unchanged. A broad
// saturated object seen through clear glass contributes luminance first;
// a small edge reflection can retain more colour. Do not tint state ink.
fn local_light(rgb:vec3<f32>,limit:f32)->vec3<f32>{
    let range=max(rgb.r,max(rgb.g,rgb.b))-min(rgb.r,min(rgb.g,rgb.b));
    let gray=dot(rgb,vec3<f32>(0.2126,0.7152,0.0722));
    return mix(vec3<f32>(gray),rgb,min(1.,limit/max(range,0.001)));
}

// A short secondary path focuses light at the grazing angle. Only a
// change of coverage can illuminate it. Equal rays cancel on flat fields,
// including solid accent artwork. Keep it underneath the native stroke.
fn caustic(rays:vec3<f32>)->vec3<f32>{
    let low=min(rays.r,min(rays.g,rays.b));
    let band=rays-vec3<f32>(low);
    let diff=max(band.r,max(band.g,band.b));
    return (band-vec3<f32>(diff*0.26))*smoothstep(0.025,0.38,diff);
}

// Real premultiplied RGBA for text and artwork in one physical pixel grid.
fn glyph(p:vec2<f32>)->vec4<f32>{
    return textureSampleLevel(bd_tex,bd_samp,(p-u.bd_min)/(u.bd_max-u.bd_min),0.);
}

// One incident-light model on either axis. Spectrum is bounded relative
// to the local substrate. A constant patch cannot introduce colour.
fn projected(p:vec2<f32>,half:vec2<f32>,n:vec2<f32>,d:f32,strength:f32,back:vec3<f32>)->vec4<f32>{
    let depth=-d/u.density;
    let reach=min(half.y/u.density*0.64,9.6);
    let arc=smoothstep(-6.,1.5,depth)*(1.-smoothstep(1.5,reach,depth));
    let power=arc*strength;
    if power<0.002 {return glyph(p);}
    let t=vec2<f32>(-n.y,n.x);
    let slope=clamp(dot(p-u.rect_min-half,t)/(32.*u.density), -1.,1.);
    let direction=n+t*(0.49*slope);
    let sample_pos=p+direction*u.density*(power*min(3.15,reach*0.37));
    let axis=direction*u.density*power*(1.16+0.42*u.speed);
    let centre=glyph(sample_pos);
    let red=glyph(sample_pos-axis);
    let blue=glyph(sample_pos+axis);
    let side=0.60*t*u.density*power;
    let haze=(glyph(sample_pos-side)+glyph(sample_pos+side))*0.5;
    let mid=mix(centre,haze,power*0.14);
    let delta=vec3<f32>(red.r-mid.r+back.r*(mid.a-red.a),0.,blue.b-mid.b+back.b*(mid.a-blue.a));
    let halo=caustic(vec3<f32>(red.a,mid.a,blue.a));
    let split=(delta*0.44+(halo-vec3<f32>(halo.g))*0.12)*power;
    let extent=max(0.,max(split.r,split.b))-min(0.,min(split.r,split.b));
    let spectrum=split*min(1.,0.203/max(0.001,extent));
    let alpha=max(mid.a,mix(mid.a,max(red.a,blue.a),0.61*power));
    let color=mid.rgb+back*(alpha-mid.a)+spectrum;
    return vec4<f32>(clamp(color,vec3<f32>(0.),vec3<f32>(alpha)),alpha);
}

// Coverage and original ink colour occupy the same pixel-aligned crop.
fn stroke(p: vec2<f32>)->vec4<f32>{
    let uv=(p-u.bd_min)/(u.bd_max-u.bd_min);
    return textureSampleLevel(bd_tex,bd_samp,uv+vec2<f32>(0.,0.5),0.);
}
fn coverage(p:vec2<f32>)->f32 {return stroke(p).a;}

// Reconstruct the three wavelengths from overlapping footprints so
// that a hairline cannot fall between samples on a high-density display.
fn substrate_ray(p:vec2<f32>,axis:vec2<f32>,split:f32,bed:vec3<f32>)->vec3<f32>{
    let r=tap(p-axis);
    let g=tap(p);
    let b=tap(p+axis);
    let low=tap(p-2.*axis);
    let high=tap(p+2.*axis);
    let lo=min(min(low,high),min(g,min(r,b)));
    let hi=max(max(low,high),max(g,max(r,b)));
    let range=length(hi-lo);
    let mean=(low+4.*r+6.*g+4.*b+high)*0.0625;
    let red=0.32*low+0.48*r+0.20*g;
    let blue=0.32*high+0.48*b+0.20*g;
    let ray=vec3<f32>(red.r,mean.g,blue.b);
    let light=mix(mean,ray,split)+0.58*split*caustic(ray);
    // Limit the peak spectrum of a neutral hairline independently
    // of any colour that is already present in the artwork.
    let colour=max(mean.r,max(mean.g,mean.b))-min(mean.r,min(mean.g,mean.b));
    return (local_light(light,colour+0.257)-bed)*smoothstep(0.15,0.31,range);
}

// Keep incident light attached to the feature passing under the lens.
fn plate(p:vec2<f32>,half:vec2<f32>,n:vec2<f32>,d:f32,strength:f32,mask:f32)->vec4<f32>{
    let segment = u.navigation > 2.5 && u.navigation < 4.5;
    let dark = select(u.tint.r < 0.5,u.navigation > 3.5,segment);
    let raised = (u.navigation > 1.5 && u.navigation < 4.5) || u.navigation > 5.5;
    let inside = max(0., -d/u.density);
    let cap = smoothstep(0.24,0.94,abs(n.x));
    let h = half.y/u.density;
    // Curvature follows the local boundary, independent of travel.
    // Retain a flat optical centre even on a tall magnifier.
    let reach = min(h*0.98,15.5+4.5*cap+min(6.,max(0.,h-22.)*0.18));
    let rim = 1.-smoothstep(0.,reach,inside);
    let incidence = dot(n,u.light_dir);
    let lip=1.-smoothstep(0.,max(0.65,0.93/u.density),abs(inside-0.41));
    let y=(p.y-u.rect_min.y)/(2.*half.y);
    let depth=4.*rim*(1.-rim);
    let curvature=strength*rim;
    let bend = min(h*0.50,9.6)*curvature*(0.57+0.43*cap);
    // Blend the optical power down on high-curvature caps. A thin
    // stem must not be stretched into a broad patch at the crossing.
    // The native glyph outside the silhouette meets the projected glyph
    // at the same coordinate. A non-zero displacement at the boundary
    // skips a whole band of input texels (including narrow letters).
    // Compress the first few points, then magnify across the shoulder.
    let entry=smoothstep(0.,min(9.5,reach*0.99),inside);
    // A larger arc needs a longer and shallower compression ramp.
    let size_gain=smoothstep(20.,49.,h);
    // On a tall lens, steep rays intercept artwork further into the
    // surface. The shorter, shallow path keeps dense text at native scale.
    let distance_from_lip=clamp(inside/(reach*0.84),0.,1.);
    let taper=mix(distance_from_lip,smoothstep(0.,1.,distance_from_lip),0.58);
    let sweep=select(0.,size_gain*strength*(1.-taper),segment);
    let displacement=bend*(1.-0.30*cap)*entry*(1.-size_gain)+sweep*min(0.16*h,10.25);
    let focus=p-n*u.density*displacement;
    let tangent=vec2<f32>(-n.y,n.x);
    let spread=(0.40+0.38*u.speed+0.35*depth)*curvature;
    let axis=n*u.density*(spread+1.73*sweep);
    let ray=tangent*u.density*(spread*0.7);
    let tint=select(select(20.,158.,raised),31.,dark)/255.;
    let base=select(0.,1.,dark||raised);
    var a=tint*(1.-strength*select(0.32,0.62,raised));
    var col=vec3<f32>(base*a);
    // A single ray fan for vertical pickers, horizontal strips and tabs.
    // The travel direction is irrelevant. At the clear centre only the
    // segment's native backdrop and unshifted label mask are needed.
    let local=p-(u.rect_min+half);
    let off=dot(local,tangent);
    let waist=off/(1.+abs(off)/(18.*u.density));
    let turn=smoothstep(0.48,1.,rim);
    let fan=curvature*(0.40+0.21*turn);
    // Keep a colour crossing attached to the projected character.
    // Native labels already have a small geometric deflection.
    let path=tangent*(fan*waist)+n*u.density*(bend-10.*turn*curvature*cap);
    let image=p-path*select(0.38,1.,segment);
    let separation=(n+tangent*clamp(waist/(6.*u.density),-1.,1.))*u.density*spread;
    var sheen=1.;
    if segment {
        let outer=tap(image+separation);
        let inner=tap(image-separation);
        // Concentrate the light of a neutral track. Coloured artwork and
        // dark glyphs are never flattened into the same white interior.
        let diffuse=(outer+inner+tap(image+ray)+tap(image-ray))*0.25;
        let bed=mix(tap(image),diffuse,0.34*curvature);
        let chroma=max(bed.r,max(bed.g,bed.b))-min(bed.r,min(bed.g,bed.b));
        let neutral=1.-smoothstep(0.02,0.34,chroma);
        let luma=dot(bed,vec3<f32>(0.2126,0.7152,0.0722));
        // Ray paths at the lifted shoulder can see beyond the rail.
        // Limit exposure locally, without borrowing the centre colour.
        let daylight=0.575+0.275*smoothstep(0.20,0.69,y);
        let track=smoothstep(0.45,0.84,luma)*neutral;
        let k=select(mix(a,mix(daylight,0.35,strength),track),a*(1.-size_gain),dark);
        let baseline=select(max(0.,luma-0.87),min(0.,luma-0.195)*(1.-size_gain),dark);
        let carried=bed-vec3<f32>(baseline*neutral*curvature);
        col=mix(carried,vec3<f32>(1.),k);
        col=local_light(col,0.19);
        // Keep label contrast on saturated substrates. Change exposure
        // only at the incident sample. Neutral track lighting is continuous.
        let level=dot(col,vec3<f32>(0.2126,0.7152,0.0722));
        let shift=select(max(0.,0.899-level),min(0.,0.215-level),dark);
        col=clamp(col+vec3<f32>(shift),vec3<f32>(0.),vec3<f32>(1.));
        // A high-contrast feature in the substrate can be narrower than
        // the sampling distance. Integrate the near and far ray on each
        // side of the same pixel. A uniform rail has zero residual.
        if curvature>0.04 && inside<0.94*reach {
            // Front and returning paths converge toward the curved end
            // of the shoulder. Sample the substrate alone, never project
            // the title onto a parallel rail.
            let width=min(0.34*reach,5.25)*strength;
            let lane=inside/max(width,0.01);
            let radial=n*u.density;
            let across=abs(local.x/half.x);
            let end_curve=smoothstep(0.34,0.61,across);
            let turn_angle=smoothstep(0.06,0.42,across+0.42*cap);
            let residual_axis=radial*(0.86+0.19*turn_angle);
            let split=0.012+0.33*turn_angle;
            let travel=width*(1.-0.89*end_curve*end_curve);
            var near=vec3<f32>(0.);
            var far=vec3<f32>(0.);
            if lane<1.62 {near=substrate_ray(p-radial*travel*1.17,residual_axis,split,col);}
            if lane>0.74 {far=substrate_ray(p+radial*travel,residual_axis,split,col);}
            let weight=strength*(1.-smoothstep(0.61,0.94,inside/reach));
            let light=mix(near,far,smoothstep(0.74,1.62,lane));
            let gain=select(0.88,1.45+0.24*max(0.,n.y),dark);
            col+=gain*weight*light;
            // At the curved ends the returning rays compress perpendicular
            // to the rail, turning a thin feature into a soft caustic. The
            // local substrate must still contain a luminance transition.
            let fold=smoothstep(0.13,0.46,across)*(1.-smoothstep(0.66,1.,end_curve));
            if fold*size_gain>0.01 {
                let depth_at_fold=width*(1.22-0.59*end_curve);
                let caustic_pos=p+radial*(0.90*inside-depth_at_fold);
                let fan_axis=radial*0.91*clamp(n.y*2.,-1.,1.);
                let path_colour=substrate_ray(caustic_pos,fan_axis,1.,carried);
                let overlap=smoothstep(0.13,0.49,length(light));
                let energy=fold*(0.42+0.29*depth)*weight*size_gain*(1.-0.92*overlap);
                let bounce=select(min(path_colour,vec3<f32>(0.)),max(path_colour,vec3<f32>(0.)),dark);
                // The two paths share an aperture. Limit the energy at their
                // overlap instead of adding both peaks at full exposure.
                col+=bounce*energy-light*(0.48*fold*weight*size_gain*overlap);
                // Keep the incident hue. Compress only the brightest residual
                // of the combined rays, without dimming either diffuse lobe.
                col=local_light(col,chroma+0.195);
            }
        }
        a=1.;
        // Native sample in the clear centre. Near the shoulder split the
        // rays, then integrate a footprint across thin strokes.
        let native=stroke(p);
        let straight=native.a;
        let ray_r=stroke(focus+axis);
        let ray_g=stroke(focus);
        let ray_b=stroke(focus-axis);
        let paths=vec3<f32>(ray_r.a,ray_g.a,ray_b.a);
        // Tangential detail distinguishes a crossing from a continuous
        // contour. Scatter farther on crossings and fade to a single ray
        // where the substrate is featureless.
        let along=tangent*u.density*2.;
        let detail=abs(coverage(focus+along)-coverage(focus-along));
        let signal=smoothstep(0.02,0.32,abs(paths.r-paths.b));
        // Reconstruct the projected coverage only where the arc magnifies
        // a glyph. Preserve exact native centre samples and put a hard bound
        // on colour separation across a high-contrast stem at all densities.
        // A single thin stem can fall between the centre samples when
        // the lens compresses lettering. Integrate the existing side rays
        // only there, and keep the reflection underneath the lettering.
        let compression=curvature*(1.-entry);
        let area=max(paths.g,max(paths.r,paths.b)*0.71);
        let resolved=mix(paths.g,area,compression);
        let sharp=mix(resolved,smoothstep(0.065,0.80,resolved),curvature*cap*(1.-size_gain));
        sheen=1.-smoothstep(0.02,0.45,area);
        let offset=clamp(paths-vec3<f32>(paths.g),vec3<f32>(-0.43),vec3<f32>(0.43));
        let spectrum=vec3<f32>(sharp)+offset*(1.01+0.21*detail)*signal*(1.-size_gain);
        let edge_ink=mix(vec3<f32>(straight),spectrum,smoothstep(0.,0.18,curvature));
        var ink=clamp(edge_ink,vec3<f32>(0.),vec3<f32>(1.));
        // The shoulder may scatter a contour in its own immediate
        // neighbourhood only. Never look across the face for a title.
        // The same normal/tangent basis turns through all four sides.
        var spectral=vec3<f32>(0.);
        if sweep>0.001 {
            // Integrate the full footprint rather than painting three discrete
            // copies of an edge. At grazing angles the dispersion fans out.
            let r=coverage(focus+2.*axis);
            let b=coverage(focus-2.*axis);
            let weights=vec3<f32>(0.31*r+0.46*paths.r+0.23*paths.g,
                                  dot(paths,vec3<f32>(0.25,0.50,0.25)),
                                  0.31*b+0.46*paths.b+0.23*paths.g);
            let mean=vec3<f32>(weights.g);
            let spread_ink=mix(mean,weights,0.08);
            ink=mix(ink,spread_ink,sweep);
            // Opposing shoulder slopes reverse the returning fan. Blend
            // through normal incidence so the spectrum cannot flip abruptly.
            let tilt=smoothstep(-0.6,0.6,2.*n.x*n.y);
            let warm=vec3<f32>(mix(weights.g,weights.b,0.53),weights.b,weights.r);
            let shoulder_light=1.-smoothstep(0.,5.,inside);
            let fan_colour=mix(weights,warm,tilt);
            spectral=caustic(fan_colour)*sweep*(0.61+0.60*shoulder_light);
        }
        if curvature>0.04 && area<0.97 && size_gain<1. {
            let band=n*u.density*(1.65+1.1*depth);
            let blur=tangent*u.density*(0.55+0.54*depth+0.7*sweep);
            let red=coverage(p-band-blur)+coverage(p-band+blur);
            let green=coverage(p-blur)+coverage(p+blur);
            let blue=coverage(p+band-blur)+coverage(p+band+blur);
            let rays=vec3<f32>(red,green,blue)*0.5;
            let scatter=caustic(rays);
            let shade=scatter-vec3<f32>(max(scatter.r,max(scatter.g,scatter.b)));
            let energy=curvature*(0.68+0.32*depth)*(1.-smoothstep(0.04,0.96,area))*(1.-size_gain);
            col+=select(shade*0.34,scatter*0.52,dark)*energy;
        }
        // Apply the same curved coverage to titles, coloured protocol
        // icons and dirty markers without substituting the accent for artwork.
        // Use the actual ink of the side rays for subpixel stems.
        var source=ray_g+(ray_r+ray_b)*0.22;
        if sweep>0.001 {
            // Keep interior details (for example a white sign on a coloured
            // icon) registered instead of stretching them into a second copy.
            let continuous=straight*min(paths.r,min(paths.g,paths.b));
            source=mix(source,native*1.44,continuous);
        }
        let pigment=select(u.tint.rgb,source.rgb/max(source.a,0.001),source.a>0.01);
        // A broad, opaque mark can fill all three rays. Keep its hue,
        // but let the same Fresnel response continue across its surface.
        let solid=sharp*(1.-detail);
        let shoulder=1.-smoothstep(0.,2.4,inside);
        let saturation=max(pigment.r,max(pigment.g,pigment.b))-min(pigment.r,min(pigment.g,pigment.b));
        let broad=size_gain*smoothstep(0.11,0.39,saturation);
        let reflection=broad*(0.012+0.38*smoothstep(0.,1.,inside/46.));
        let gleam=strength*(reflection+solid*(0.035*rim+shoulder*(0.14+0.25*size_gain)+0.08*lip));
        let reflected=mix(pigment,vec3<f32>(1.),gleam);
        col=mix(col,reflected,ink);
        // The short wavelengths follow the outer side of a crossing.
        // Broad, solid marks may be opaque at the point of contact.
        col+=caustic(paths)*curvature*0.095*(1.-size_gain)+spectral*0.54;
    } else if curvature > 0. && u.navigation < 4.5 {
        // Foreground glyphs stay native. Only show the chromatic residual
        // of a contour, so the reprojected stroke never makes a second
        // dark copy. A solid patch, including an accent fill, splits to zero.
        let outer=tap(image+separation);
        let inner=tap(image-separation);
        let mid=tap(image);
        let scattered=(tap(image+ray)+tap(image-ray)+outer+inner)*0.25;
        let delta=outer-inner;
        let contrast=smoothstep(0.035,0.32,length(delta));
        let detail=smoothstep(0.025,0.23,length(mid-scattered));
        let response=curvature*contrast*(0.48+0.52*detail);
        let spectral=vec3<f32>(delta.r,0.,-delta.b);
        let prism=clamp(scattered+spectral*0.42,vec3<f32>(0.),vec3<f32>(1.));
        let weight=response*0.42;
        col=mix(col,local_light(prism,0.38),weight);
        a=mix(a,1.,weight);
    }
    // Grazing light is confined to the silhouette, with no dark inset.
    let light=0.14+0.57*pow(abs(incidence),4.)+select(0.,0.50*size_gain,segment);
    let spec=sheen*lip*mix(select(select(0.29,0.58,raised),0.086,dark),light*select(1.,0.39,dark),strength);
    col=mix(col,vec3<f32>(1.),spec);
    a=mix(a,1.,spec);
    col=clamp(col,vec3<f32>(0.),vec3<f32>(a));
    if u.srgb_out>0.5 {col=srgb_to_linear(col/max(a,0.001))*a;}
    return vec4<f32>(col,a)*mask;
}

// A moving picker has a transparent crop around the entire label.
fn through_ink(p:vec2<f32>,half:vec2<f32>,n:vec2<f32>,d:f32,strength:f32,mask:f32)->vec4<f32>{
    let substrate=plate(p,half,n,d,strength,mask);
    var ink=projected(p,half,n,d,strength,vec3<f32>(select(0.93,0.18,u.tint.r<0.5)));
    if u.srgb_out>0.5 {ink=vec4<f32>(srgb_to_linear(ink.rgb/max(ink.a,0.001))*ink.a,ink.a);}
    return ink+substrate*(1.-ink.a);
}

@fragment
fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    let p = frag.xy;
    let center = (u.rect_min + u.rect_max) * 0.5;
    let half = (u.rect_max - u.rect_min) * 0.5;
    let edge = boundary(p-center,half);
    let d = edge.z;
    let n = edge.xy;
    let aa = max(0.84, 0.72 * fwidth(d));
    let mask = 1. - smoothstep(-aa, aa, d);
    if u.navigation > 4.5 {
        let power=clamp((1.-u.tint.a)/0.81,0.,1.);
        return through_ink(p,half,n,d,power,mask);
    }
    if mask <= 0. { discard; }

    let panel = u.panel > 0.5;
    let capsule = !panel && u.navigation > -1.5 && u.radius > half.y*0.88;
    let navigation = u.navigation > 0.5;
    let field = u.navigation < -1.5;
    let knob = u.navigation < -0.5 && !field;
    let strength = select(clamp((1. - u.tint.a) / 0.81, 0., 1.), smoothstep(0.,0.92,u.opacity), panel);
    if navigation {
        return plate(p,half,n,d,strength,mask);
    }
    let width = select(min(u.edge_width,min(half.x,half.y)*0.88), half.y * 0.94, capsule && !navigation);
    let rim = smoothstep(-width, 0., d);
    var at = p;
    var color: vec3<f32>;
    if knob {
        // The center shows the narrow, focused image of the track. At the lip
        // a returning ray picks up its colour again. Keep the two boundaries
        // distinct when the switch is viewed at 1x. No hue is painted on.
        let q = (p-center) / half;
        let shoulder = 1. - smoothstep(0., 2.0 * u.density, -d);
        // The track enters through the end of the lens nearest its centre.
        // Locate the inside edge from two points on the bed, not on glyphs.
        // Compare against the bed instead of assuming a lighter outside.
        // This keeps the open side of the returning arc correct in dark mode.
        let axis = vec2<f32>(22.1 * u.density,0.);
        let bed = tap(center);
        let left = length(tap(center - axis) - bed);
        let right = length(tap(center + axis) - bed);
        let towards = clamp((right - left)*8.,-1.,1.);
        // As the lens reaches the middle of the bed its two sides
        // see similar illumination and the transmitted track opens up.
        let balance=1.-smoothstep(0.04,0.94,abs(towards));
        let focused=(p-center)*vec2<f32>(1.056,1.39+1.24*(1.-strength)-0.16*balance);
        // The caustic advances as contact takes hold, then retreats as
        // the rail slides past the centre. Bound it by the illuminated bed.
        let gap = (1.-strength)*half.x*1.55 + strength*4.15*u.density;
        // The inner caustic returns to the bed along its long edges. Do
        // not pull both end caps inward, which would close the open end.
        let fold = shoulder * (1.-smoothstep(0.45,0.96,n.x*towards));
        let lift = smoothstep(0.0,0.68,strength);
        // The near end opens onto the rail. The two return curves have
        // steep tangents here, so separate the wavelengths along the fan
        // rather than adding the same coloured stroke around the lens.
        // Hand the returning arc from one end of the rail to the other.
        // At the midpoint the two cap samples match. Do not divide by their
        // difference or collapse the whole optical return for that frame.
        let opening = smoothstep(-0.38,0.38,-q.x*towards);
        let x = abs(q.x);
        let arc = smoothstep(0.23,0.77,x)*lift*opening;
        let crest = 4.*arc*(1.-arc)*smoothstep(0.21,0.53,abs(q.y));
        let shifted = vec2<f32>(focused.x*(1.-arc*0.12)+gap*towards,
                                focused.y*(1.-arc*0.52));
        let projected = center + mix(shifted,(p-center)*vec2<f32>(0.84,0.23),fold*lift);
        let radial = q / max(length(q), 0.001);
        let bend = mix(radial,vec2<f32>(0.,sign(q.y)),crest);
        let saturation = smoothstep(0.028,0.15,abs(bed.g-bed.r));
        // The grey end of a switch still has a luminance boundary. Using
        // green saturation alone lost the return ray on the way back.
        let bed_edge = smoothstep(0.018,0.20,max(left,right));
        let incident_light = max(saturation,bed_edge);
        let arc_light = crest * incident_light * smoothstep(0.36,0.85,strength);
        let delta = bend*u.density*(0.73+0.24*u.speed+1.15*arc_light);
        let normal = tap(projected);
        let warm = tap(projected - delta);
        let cool = tap(projected + delta);
        let spectral = vec3<f32>(warm.r,normal.g,cool.b);
        let contact = smoothstep(0.08,0.5,strength);
        // Diffuse only the projected bed. Never blur the silhouette or
        // nearby type. Scattering broadens as the contact area collapses.
        let spread = u.density*(0.96 + 2.25*(1.-strength))*(1.-shoulder);
        let a = vec2<f32>(spread,spread*0.67);
        let b = vec2<f32>(-a.y,a.x);
        let scatter = (tap(projected+a)+tap(projected-a)+tap(projected+b)+tap(projected-b))*0.25;
        let diffuse = mix((warm+2.*normal+cool)*0.25,scatter,0.54);
        let energy = max(arc_light,shoulder);
        color = mix(diffuse,spectral,contact*(0.11+0.82*energy));
        // Return light changes spectral order at grazing incidence. Keep
        // the two bands separated and let them die out with the rail tint.
        let return_path = (x-0.58+0.20*(abs(q.y)-0.70))*half.x/u.density;
        let return_band = exp(-return_path*return_path*1.22);
        let incident = smoothstep(0.46,0.76,abs(q.y))*smoothstep(0.50,0.95,strength)*incident_light*opening;
        let light_diff = max(vec3<f32>(0.), vec3<f32>(1.)-normal);
        let reflected = light_diff * vec3<f32>(0.36,0.09,-0.49);
        if incident*return_band > 0.002 {
            // The reflected ray crosses the far side of the track later
            // than the transmitted rays. Uniform tracks return no colour.
            let far = tap(projected + bend * (5.7*u.density));
            let boundary_light = smoothstep(0.016,0.14,length(far-normal)+length(warm-cool));
            color += reflected*return_band*incident*boundary_light;
        }
        // The centre sample locates the switch rail; never broadcast
        // its hue to other pixels on the thumb.
        color += normal * (0.028*strength*smoothstep(0.028,0.15,abs(normal.g-normal.r)));
    } else if rim > 0. {
        // Only the curved shoulder bends rays. Integrate across the footprint
        // of the displaced pixel along its normal so thin lines cannot alias.
        let distance = u.refraction * strength;
        let t = clamp(1. + d / width, 0., 1.);
        // Along a long, straight edge a purely normal offset cannot bend a
        // stripe perpendicular to it. The tangent tapers toward the corners.
        let local = (p-center)/half;
        let tangent = local - n*dot(local,n);
        // Do not drag a perpendicular stripe sideways across the flat
        // face of a large sheet. The tangential return peaks at the lip.
        let bend = n + tangent * select(0.16,0.69*rim*rim,panel);
        // Circular glass cap: the surface tilt grows toward the lip.
        // Refract the ray toward the normal (air / glass ≈ 1 / 1.5).
        // A convex thumb magnifies the far side of the track instead of
        // reproducing the same flat green fill over its whole silhouette.
        let sin_i = t * t;
        let cos_i = sqrt(max(0., 1. - sin_i * sin_i));
        let sin_r = sin_i / 1.5;
        let cos_r = sqrt(1. - sin_r * sin_r);
        let offset = sin_i * cos_r - cos_i * sin_r;
        at += bend * distance * mix(rim, offset, select(0.14, 0.72, capsule));
        let spread = (0.30 * 6. * t * (1.-t) * distance / width + 0.46 * rim * u.density);
        let axis = bend * spread;
        let outer = tap(at + axis);
        let inner = tap(at - axis);
        let mid = tap(at);
        // Spectral separation is local to high contrast incident light.
        let split = (0.19 + 0.058*u.speed)*rim;
        let prism = vec3<f32>(split, 0., -split);
        color = 0.5 * mid + (0.25 + prism) * outer + (0.25 - prism) * inner;
        // On broad surfaces use the slope of the return ray to focus
        // coloured light from behind the glass. Uniform areas stay neutral.
        if panel && rim > 0.19 {
            let bounce = tap(p-bend*(2.6*u.density));
            let scatter = (outer+inner+mid+bounce)*0.25;
            let contrast = min(1.,length(mid-bounce)*1.6);
            let focus = 4.*rim*(1.-rim)*contrast;
            let bands = vec3<f32>(bounce.r,scatter.g,outer.b);
            color = mix(color,0.60*bands+0.40*scatter,focus*0.55);
        }
    } else {
        // One unshifted sample across the flat face, irrespective of hue.
        color = tap(at);
    }
    // Bound extreme luminance behind large surfaces. Avoid evaluating a
    // second blurred layer. Identical colours have identical transmission.
    let luma = vec3<f32>(0.2126, 0.7152, 0.0722);
    let contrast = abs(dot(u.tint.rgb - color, luma));
    let dark = u.tint.r < 0.5;
    // Keep the face optically flat. Only lift deep shadows where the
    // secondary text colour would otherwise disappear against the backdrop.
    let veil = select(0., smoothstep(0.66, 0.98, contrast) * 0.26, panel && !dark);
    var col = mix(color,u.tint.rgb,min(1.,u.tint.a + veil));
    if knob {
        col = mix(color,u.tint.rgb,pow(u.tint.a,4.25));
    }
    if knob {
        let y = (p.y-center.y)/half.y;
        let light = dot(n,u.light_dir);
        let lip = 1.-smoothstep(0.,max(0.92,1.28*u.density),abs(d+0.51*u.density));
        let ring = exp(-pow(abs(d/u.density+1.36),2.));
        let fill = 0.08+0.097*smoothstep(-0.5,1.,y);
        col = mix(col,vec3<f32>(1.),fill*strength);
        col *= 1.-strength*(ring*(0.005+0.023*max(0.,light))+0.012*max(-y,0.));
        col = mix(col,vec3<f32>(1.),strength*lip*(0.4-0.34*light));
    }
    if panel || field {
        col=local_light(col,0.216+0.24*rim);
    }
    if panel && !dark {
        let y = dot(col,luma);
        col += vec3<f32>(max(0., 0.712-y));
    }
    if panel && dark {
        // A bright graphic behind secondary labels must not wash out text.
        // Compress highlights without substituting a second, blurred image.
        let brightness = dot(col, luma);
        let excess = max(0., brightness - 0.20);
        let adjusted = min(0.20, brightness) + excess / (1. + 9. * excess);
        col *= adjusted / max(0.0001, brightness);
    }
    if rim > 0. && !knob {
        let light = dot(u.light_dir,n);
        let square = light*light;
        let arc = square*square;
        let x = (d + max(0.72,0.68*u.density)) / max(aa,0.74*u.density);
        let glint = exp(-x*x);
        if capsule && !navigation {
            // Reflected light across the curved cap travels with the pointer.
            let return_ray = tap(p - n * (4. * u.density));
            let shoulder = 4. * rim * (1.-rim);
            col = mix(col, return_ray, strength * rim * 0.32);
            col *= 1. - strength * shoulder * (0.075 - 0.05 * light);
            col = mix(col,vec3<f32>(1.), strength * (0.05 + 0.1*max(light, 0.)) * shoulder);
        }
        // A moving optical shoulder, independent of fill. The edge faces
        // the pointer, the return highlight sits inside the opposite lip.
        let side = 0.5 + 0.5 * light;
        let shoulder = 4. * rim * (1.-rim);
        let bounce = (1.-side) * shoulder * (1.-rim);
        let gloss = select(0.065, 0.23, capsule && !navigation);
        col += (vec3<f32>(1.) - col) * gloss * strength * bounce;
        let grazing = select(0.049, 0.023, navigation || panel);
        col *= 1. - strength * (1.-arc) * grazing * rim;
        let reflected = (0.12 + 0.88 * arc) * (0.52 + 0.48 * side) * glint * select(1.,0.36,navigation && dark);
        col = mix(col,vec3<f32>(1.),u.specular * strength * reflected);
    }
    if panel {
        // Finely illuminate the perimeter, including the underside. Interior
        // luminance and all text remain independent of the highlight.
        let lip = 1.-smoothstep(0.,max(aa,1.15*u.density), abs(d+0.65*u.density));
        let facing = dot(u.light_dir,n);
        col = mix(col,vec3<f32>(1.),lip*(0.20+0.34*abs(facing))*strength);
    }
    if u.panel > 1.5 {
        // Wider optical shoulder on the compact colour well. Keep the
        // centre neutral and never transmit labels behind the popover.
        let depth = max(0.,-d/u.density);
        let shoulder = exp(-depth*0.32);
        let facing=dot(n,u.light_dir);
        let streak=pow(abs(facing),3.);
        let side=0.5+0.5*facing;
        col*=1.-strength*shoulder*(0.09+0.08*(1.-streak));
        col=mix(col,vec3<f32>(1.),strength*shoulder*streak*(0.12+0.22*side));
        col=mix(col,vec3<f32>(1.),strength*0.048*(0.5-0.5*(p.y-center.y)/half.y));
    }
    if field {
        // This weight composites under the control's own content. Refract only
        // the incident scene, including on light, nearly white backgrounds.
        let local = (p-center)/half;
        let incidence = clamp(1.-length(local-u.light_dir*0.73)*0.57,0.,1.);
        let light = dot(n,u.light_dir);
        let caustic = pow(abs(light),3.) * rim;
        let lens = mix(color,vec3<f32>(1.),0.05*incidence+0.28*caustic);
        let ink = mix(lens,u.tint.rgb,u.tint.a);
        let transmission = mix(u.tint.a,1.,0.02+0.24*rim);
        // Use premultiplied alpha to let the already drawn parent sheet
        // carry its own colour, without copying neighbouring form content.
        col = mix(u.tint.rgb,ink,1. - u.tint.a/transmission);
        if u.srgb_out>0.5 { col=srgb_to_linear(col); }
        return vec4<f32>(col,1.)*mask*transmission;
    }
    if (u.srgb_out > 0.5) {
        col = srgb_to_linear(col);
    }

    return vec4<f32>(col * mask, mask) * u.opacity;
}
