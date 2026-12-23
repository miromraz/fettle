//! Offscreen OpenGL ES with exact integer results, so that a wrong pixel is a hardware or driver
//! error and never a rounding question.
use glow::HasContext;
use khronos_egl as egl;
use std::time::Instant;

pub const W: u32 = 1080;
pub const H: u32 = 2340;

type Egl = egl::DynamicInstance<egl::EGL1_5>;

pub struct Gpu {
    pub gl: glow::Context,
    pub renderer: String,
    pub version: String,
    egl: Egl,
    display: egl::Display,
    context: egl::Context,
}

impl Drop for Gpu {
    fn drop(&mut self) {
        let _ = self.egl.make_current(self.display, None, None, None);
        let _ = self.egl.destroy_context(self.display, self.context);
        let _ = self.egl.terminate(self.display);
    }
}

fn check(gl: &glow::Context) -> Result<(), String> {
    match unsafe { gl.get_error() } {
        glow::NO_ERROR => Ok(()),
        glow::CONTEXT_LOST => Err("the GPU context was lost (GPU reset)".into()),
        e => Err(format!("OpenGL error 0x{e:x}")),
    }
}

/// The same mixing function in GLSL and in Rust.
const MIX: &str = "uint mix32(uint x){for(int i=0;i<ROUNDS;i++){x^=x>>16;x*=0x45d9f3bu;x^=x>>15;x+=0x9e3779b9u;}return x;}";
fn mix32(mut x: u32, rounds: u32) -> u32 {
    for _ in 0..rounds {
        x ^= x >> 16;
        x = x.wrapping_mul(0x45d_9f3b);
        x ^= x >> 15;
        x = x.wrapping_add(0x9e37_79b9);
    }
    x
}

impl Gpu {
    pub fn open() -> Result<Gpu, String> {
        let e = |what: &str, e: egl::Error| format!("{what}: {e}");
        let lib = unsafe { Egl::load_required() }.map_err(|e| format!("EGL is not installed: {e}"))?;
        const SURFACELESS: egl::Enum = 0x31dd; // EGL_PLATFORM_SURFACELESS_MESA
        let display = unsafe { lib.get_platform_display(SURFACELESS, egl::DEFAULT_DISPLAY, &[egl::ATTRIB_NONE]) }.map_err(|x| e("EGL display", x))?;
        lib.initialize(display).map_err(|x| e("EGL start", x))?;
        lib.bind_api(egl::OPENGL_ES_API).map_err(|x| e("OpenGL ES", x))?;
        let config = lib
            .choose_first_config(display, &[egl::RENDERABLE_TYPE, egl::OPENGL_ES3_BIT, egl::SURFACE_TYPE, 0, egl::NONE])
            .map_err(|x| e("EGL config", x))?
            .ok_or("no EGL config for OpenGL ES 3")?;
        let attrs = [egl::CONTEXT_MAJOR_VERSION, 3, egl::CONTEXT_MINOR_VERSION, 1, egl::NONE];
        let context = lib.create_context(display, config, None, &attrs).map_err(|x| e("OpenGL ES 3.1 context", x))?;
        lib.make_current(display, None, None, Some(context)).map_err(|x| e("EGL make current", x))?;
        let gl = unsafe { glow::Context::from_loader_function(|n| lib.get_proc_address(n).map_or(std::ptr::null(), |p| p as *const _)) };
        let (renderer, version) = unsafe { (gl.get_parameter_string(glow::RENDERER), gl.get_parameter_string(glow::VERSION)) };
        Ok(Gpu { gl, renderer, version, egl: lib, display, context })
    }

    /// True if the CPU does the drawing.
    pub fn software(&self) -> bool {
        ["llvmpipe", "softpipe", "swrast"].iter().any(|s| self.renderer.contains(s))
    }

    fn program(&self, stages: &[(u32, String)]) -> Result<glow::Program, String> {
        let gl = &self.gl;
        unsafe {
            let p = gl.create_program()?;
            for (kind, body) in stages {
                let s = gl.create_shader(*kind)?;
                gl.shader_source(s, &format!("#version 310 es\nprecision highp float;precision highp int;\n{body}"));
                gl.compile_shader(s);
                if !gl.get_shader_compile_status(s) {
                    return Err(format!("shader compiler: {}", gl.get_shader_info_log(s)));
                }
                gl.attach_shader(p, s);
            }
            gl.link_program(p);
            if !gl.get_program_link_status(p) {
                return Err(format!("shader linker: {}", gl.get_program_info_log(p)));
            }
            Ok(p)
        }
    }

    /// Two triangles over the whole target; the fragment shader hashes its position.
    fn drawer(&self, rounds: u32) -> Result<glow::Program, String> {
        let vs = "void main(){vec2 p=vec2(gl_VertexID&1,gl_VertexID>>1);gl_Position=vec4(p*2.-1.,0,1);}";
        let fs = format!(
            "{}uniform highp uint seed;out vec4 c;void main(){{uvec2 p=uvec2(gl_FragCoord.xy);uint v=mix32(p.x+p.y*{W}u+seed);\
             c=vec4(v&255u,v>>8&255u,v>>16&255u,v>>24)/255.;}}",
            MIX.replace("ROUNDS", &rounds.to_string())
        );
        self.program(&[(glow::VERTEX_SHADER, vs.into()), (glow::FRAGMENT_SHADER, fs)])
    }

    fn target(&self) -> Result<(), String> {
        let gl = &self.gl;
        unsafe {
            let t = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
            gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, W as i32, H as i32);
            let f = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(f));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(t), 0);
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                return Err("the GPU refused a render target of the size of the screen".into());
            }
            gl.viewport(0, 0, W as i32, H as i32);
            gl.bind_vertex_array(Some(gl.create_vertex_array()?));
        }
        check(gl)
    }

    /// Draw a screen of hashes and count the wrong pixels.
    pub fn render_errors(&self) -> Result<usize, String> {
        const ROUNDS: u32 = 4;
        let p = self.drawer(ROUNDS)?;
        self.target()?;
        let mut px = vec![0u8; (W * H * 4) as usize];
        unsafe {
            self.gl.use_program(Some(p));
            self.gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            self.gl.read_pixels(0, 0, W as i32, H as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut px)));
        }
        check(&self.gl)?;
        Ok(px.as_chunks::<4>().0.iter().enumerate().filter(|(i, c)| u32::from_le_bytes(**c) != mix32(*i as u32, ROUNDS)).count())
    }

    /// Hash a million numbers in a compute shader. (wrong results, millions of rounds per second)
    pub fn compute_errors(&self) -> Result<(usize, f64), String> {
        const N: u32 = 1 << 20;
        const ROUNDS: u32 = 64;
        let gl = &self.gl;
        let cs = format!(
            "layout(local_size_x=64)in;layout(std430,binding=0)buffer B{{uint v[];}};{}void main(){{uint i=gl_GlobalInvocationID.x;v[i]=mix32(v[i]);}}",
            MIX.replace("ROUNDS", &ROUNDS.to_string())
        );
        let p = self.program(&[(glow::COMPUTE_SHADER, cs)])?;
        let input: Vec<u8> = (0..N).flat_map(|i| i.to_le_bytes()).collect();
        let mut out = vec![0u8; input.len()];
        let secs;
        unsafe {
            let b = gl.create_buffer()?;
            gl.bind_buffer_base(glow::SHADER_STORAGE_BUFFER, 0, Some(b));
            gl.buffer_data_u8_slice(glow::SHADER_STORAGE_BUFFER, &input, glow::DYNAMIC_COPY);
            gl.use_program(Some(p));
            gl.finish();
            let t = Instant::now();
            gl.dispatch_compute(N / 64, 1, 1);
            gl.memory_barrier(glow::BUFFER_UPDATE_BARRIER_BIT);
            gl.finish();
            secs = t.elapsed().as_secs_f64();
            let m = gl.map_buffer_range(glow::SHADER_STORAGE_BUFFER, 0, out.len() as i32, glow::MAP_READ_BIT);
            if m.is_null() {
                return Err("could not read the results back".into());
            }
            std::ptr::copy_nonoverlapping(m, out.as_mut_ptr(), out.len());
            gl.unmap_buffer(glow::SHADER_STORAGE_BUFFER);
        }
        check(gl)?;
        let wrong = out.as_chunks::<4>().0.iter().enumerate().filter(|(i, c)| u32::from_le_bytes(**c) != mix32(*i as u32, ROUNDS)).count();
        Ok((wrong, N as f64 * ROUNDS as f64 / secs / 1e6))
    }

    /// Prepare a heavy full-screen draw. Each call of the result draws one frame and waits for it.
    pub fn load(&self) -> Result<impl FnMut() -> Result<f64, String> + '_, String> {
        let p = self.drawer(48)?;
        self.target()?;
        let seed = unsafe {
            self.gl.use_program(Some(p));
            self.gl.get_uniform_location(p, "seed")
        };
        let mut n = 0;
        Ok(move || {
            let t = Instant::now();
            n += 1;
            unsafe {
                self.gl.uniform_1_u32(seed.as_ref(), n);
                self.gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                self.gl.finish();
            }
            check(&self.gl)?;
            Ok(t.elapsed().as_secs_f64())
        })
    }
}
