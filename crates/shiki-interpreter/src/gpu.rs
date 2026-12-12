//! Only fixed kernels cross the device boundary. No guest code, handles
//! or host pointers are interpolated into shader text.
use shiki_syntax::Dtype;
use std::{cell::RefCell, sync::mpsc};
use wgpu::util::DeviceExt;

struct Context {
    device: wgpu::Device,
    queue: wgpu::Queue,
}
thread_local! {static DEVICE:RefCell<Option<Context>>=const{ RefCell::new(None) };}

pub fn active() -> bool {
    DEVICE.with_borrow(Option::is_some)
}

pub(crate) fn supports(dtype: Dtype) -> bool {
    dtype == Dtype::F32
        || dtype == Dtype::F64
            && DEVICE.with_borrow(|d| {
                d.as_ref()
                    .is_some_and(|c| c.device.features().contains(wgpu::Features::SHADER_F64))
            })
}

pub fn with_device<T>(work: impl FnOnce(&str) -> T) -> Result<T, String> {
    if active() {
        return Err("nested GPU session".into());
    }
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .map_err(|e| format!("no compatible WebGPU adapter: {e}"))?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::SHADER_F64,
        ..Default::default()
    }))
    .map_err(|e| e.to_string())?;
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            DEVICE.set(None);
        }
    }
    DEVICE.set(Some(Context { device, queue }));
    let _reset = Reset;
    Ok(work(&format!(
        "{} ({:?}, {:?})",
        info.name, info.backend, info.device_type
    )))
}

pub(crate) fn compute(dtype: Dtype, op: &str, a: &[f64], b: &[f64]) -> Result<Vec<f64>, String> {
    DEVICE.with_borrow(|dev| {
        dev.as_ref()
            .ok_or("no active GPU device")?
            .dispatch(dtype, op, a, b, None)
    })
}
pub(crate) fn matmul(
    dtype: Dtype,
    a: &[f64],
    b: &[f64],
    dims: [usize; 3],
) -> Result<Vec<f64>, String> {
    DEVICE.with_borrow(|dev| {
        dev.as_ref()
            .ok_or("no active GPU device")?
            .dispatch(dtype, "matmul", a, b, Some(dims))
    })
}

/// Input dimensions, packed words and IDs are checked by standard::inference.
pub(crate) fn inference(weights: &[u8], params: &[u8], vocab: usize) -> Result<Vec<f64>, String> {
    DEVICE.with_borrow(|dev| {
        dev.as_ref().ok_or("no active GPU device")?.run_kernel(
            include_str!("inference.wgsl"),
            weights,
            params,
            vocab,
            1,
            Dtype::F32,
        )
    })
}

impl Context {
    fn dispatch(
        &self,
        dtype: Dtype,
        op: &str,
        a: &[f64],
        b: &[f64],
        dims: Option<[usize; 3]>,
    ) -> Result<Vec<f64>, String> {
        let scalar = match dtype {
            Dtype::F16 | Dtype::BF16 => return Err("GPU supports F32 or F64 only".into()),
            Dtype::F32 => "f32",
            Dtype::F64 => "f64",
        };
        let (len, body) = match dims {
            Some([m, k, n])
                if m.checked_mul(k) == Some(a.len()) && k.checked_mul(n) == Some(b.len()) =>
            {
                let len = m.checked_mul(n).ok_or("invalid matrix size")?;
                (
                    len,
                    format!(
                        r#"
    let row = i / {n}u;
    let col = i % {n}u;
    var sum: {scalar} = 0.0;
    for (var t = 0u; t < {k}u; t++) {{
        sum += a[row * {k}u + t] * b[t * {n}u + col];
    }}
    out[i] = sum;"#
                    ),
                )
            }
            None if a.len() == b.len() && matches!(op, "+" | "-" | "*") => {
                (a.len(), format!("out[i] = a[i] {op} b[i];"))
            }
            _ => return Err("unsupported GPU dispatch".into()),
        };
        if [a.len(), b.len(), len]
            .into_iter()
            .any(|n| !(1..=1_048_576).contains(&n))
        {
            return Err("invalid GPU buffer length".into());
        }
        let src = format!(
            r#"
@group(0) @binding(0) var<storage,read> a: array<{scalar}>;
@group(0) @binding(1) var<storage,read> b: array<{scalar}>;
@group(0) @binding(2) var<storage,read_write> out: array<{scalar}>;
@compute @workgroup_size(64)
fn kernel(@builtin(global_invocation_id) index:vec3<u32>) {{
    let i = index.x;
    if (i < arrayLength(&out)) {{ {body} }}
}}
"#
        );
        let encode = |v: &[f64]| -> Vec<u8> {
            match dtype {
                Dtype::F16 | Dtype::BF16 => unreachable!("checked GPU precision"),
                Dtype::F32 => v.iter().flat_map(|x| (*x as f32).to_le_bytes()).collect(),
                Dtype::F64 => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
            }
        };
        self.run_kernel(
            &src,
            &encode(a),
            &encode(b),
            len,
            (len as u32).div_ceil(64),
            dtype,
        )
    }

    fn run_kernel(
        &self,
        src: &str,
        a: &[u8],
        b: &[u8],
        len: usize,
        groups: u32,
        dtype: Dtype,
    ) -> Result<Vec<f64>, String> {
        let device = &self.device;
        let size = (len * if dtype == Dtype::F32 { 4 } else { 8 }) as u64;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shiki tensor"),
            source: wgpu::ShaderSource::Wgsl(src.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &shader,
            entry_point: Some("kernel"),
            compilation_options: Default::default(),
            cache: None,
        });
        if let Some(err) = pollster::block_on(scope.pop()) {
            return Err(err.to_string());
        }
        use wgpu::BufferUsages as Usage;
        let input = |bytes: &[u8]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytes,
                usage: Usage::STORAGE,
            })
        };
        let (left, right) = (input(a), input(b));
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let out = buffer(Usage::STORAGE | Usage::COPY_SRC);
        let read = buffer(Usage::MAP_READ | Usage::COPY_DST);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: left.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: right.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: out.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(groups, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&out, 0, &read, 0, size);
        self.queue.submit([encoder.finish()]);
        let slice = read.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let values = {
            let bytes = slice.get_mapped_range();
            match dtype {
                Dtype::F16 | Dtype::BF16 => unreachable!("checked GPU precision"),
                Dtype::F32 => bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|x| f32::from_le_bytes(*x) as f64)
                    .collect(),
                Dtype::F64 => bytes
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|x| f64::from_le_bytes(*x))
                    .collect(),
            }
        };
        read.unmap();
        Ok(values)
    }
}

// Dispatch one workgroup for each (query row, head) pair.
pub(crate) fn attention(
    input: &[u8],
    params: &[u8],
    n: usize,
    groups: u32,
) -> Result<Vec<f64>, String> {
    DEVICE.with_borrow(|dev| {
        dev.as_ref().ok_or("no active GPU device")?.run_kernel(
            include_str!("multi_head.wgsl"),
            input,
            params,
            n,
            groups,
            Dtype::F32,
        )
    })
}
