//! Only fixed kernels cross the device boundary. No guest code, handles
//! or host pointers are interpolated into shader text.
use crate::tensor::Kernel;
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
        required_features: if std::env::var_os("SHIKI_GPU_DISABLE_F64").as_deref()
            == Some(std::ffi::OsStr::new("1"))
        {
            wgpu::Features::empty()
        } else {
            adapter.features() & wgpu::Features::SHADER_F64
        },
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

pub(crate) fn compute(
    dtype: Dtype,
    op: Kernel,
    a: &[f64],
    b: &[f64],
    width: usize,
) -> Result<Vec<f64>, String> {
    DEVICE.with_borrow(|dev| {
        dev.as_ref().ok_or("no active GPU device")?.dispatch(
            dtype,
            Program::Tensor(op, width),
            a,
            b,
        )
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
            .dispatch(dtype, Program::Product(dims), a, b)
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

#[derive(Clone, Copy)]
enum Program {
    Product([usize; 3]),
    Tensor(Kernel, usize),
}

fn row_kernel(op: Kernel) -> String {
    use Kernel::*;
    if op == Max {
        return "let peak = maximum(lane,start); if (lane==0u) { out[row] = peak; }".into();
    }
    let (update, result) = match op {
        Sum => ("a[i]", "if (lane==0u) { out[row]=total; }"),
        Mean => ("a[i]", "if (lane==0u) { out[row]=total/Scalar(width); }"),
        SoftmaxGrad => (
            "a[i]*b[i]",
            "for (var j=lane; j<width; j+=64u) { let i=start+j; out[i]=a[i]*(b[i]-total); }",
        ),
        Softmax => (
            "tensor_exp(a[i]-peak)",
            "for (var j=lane; j<width; j+=64u) { let i=start+j; out[i]=tensor_exp(a[i]-peak)/total; }",
        ),
        MaxWeight => (
            "select(Scalar(0.0),Scalar(1.0),a[i]==peak)",
            "for (var j=lane; j<width; j+=64u) { let i=start+j; out[i]=select(Scalar(0.0),Scalar(1.0)/total,a[i]==peak); }",
        ),
        _ => unreachable!(),
    };
    let prefix = if matches!(op, Softmax | MaxWeight) {
        "let peak = maximum(lane,start);"
    } else {
        ""
    };
    format!(
        r#"
    {prefix}
    var value: Scalar = 0.0;
    for (var j=lane; j<width; j+=64u) {{
        let i=start+j;
        value += {update};
    }}
    let total = combine(lane,value,false);
    {result}"#
    )
}

impl Context {
    fn dispatch(
        &self,
        dtype: Dtype,
        program: Program,
        a: &[f64],
        b: &[f64],
    ) -> Result<Vec<f64>, String> {
        use Kernel::*;
        let scalar = match dtype {
            Dtype::F32 => "f32",
            Dtype::F64 if self.device.features().contains(wgpu::Features::SHADER_F64) => "f64",
            _ => return Err("GPU supports F32 or F64 with SHADER_F64 only".into()),
        };
        let mut src = format!(
            r#"
alias Scalar = {scalar};
@group(0) @binding(0) var<storage,read> a: array<Scalar>;
@group(0) @binding(1) var<storage,read> b: array<Scalar>;
@group(0) @binding(2) var<storage,read_write> out: array<Scalar>;
"#
        );
        if matches!(
            program,
            Program::Tensor(Exp | Tanh | TanhSlope | Softmax, _)
        ) {
            src.push_str(if dtype == Dtype::F64 {
                include_str!("exp64.wgsl")
            } else {
                r#"
fn tensor_exp(x:f32) -> f32 { return exp(x); }
fn tensor_tanh(x:f32) -> f32 {
    if (abs(x) < 0.25) { return tanh(x); }
    let t = exp(-2.0 * abs(x));
    let y = (1.0-t)/(1.0+t);
    return select(y,-y,x<0.0);
}
"#
            });
        }
        let (len, groups) = match program {
            Program::Tensor(op, width) if op.rows() => {
                let rows = a.len() / width;
                let len = if op.reduction() { rows } else { a.len() };
                src.push_str(&format!("const width = {width}u;\n"));
                src.push_str(&include_str!("reduce.wgsl").replace("// BODY", &row_kernel(op)));
                (len, rows as u32)
            }
            _ => {
                let (len, body) = match program {
                    Program::Product([m, k, n])
                        if m.checked_mul(k) == Some(a.len())
                            && k.checked_mul(n) == Some(b.len()) =>
                    {
                        (
                            m.checked_mul(n).ok_or("invalid matrix size")?,
                            format!(
                                r#"
    let row = i / {n}u;
    let col = i % {n}u;
    var sum: Scalar = 0.0;
    for (var t = 0u; t < {k}u; t++) {{
        sum += a[row * {k}u + t] * b[t * {n}u + col];
    }}
    out[i] = sum;"#
                            ),
                        )
                    }
                    Program::Product(_) => return Err("invalid GPU matrix dimensions".into()),
                    Program::Tensor(op, width) => {
                        let expr = match op {
                            Add => "a[i]+b[i]",
                            Sub => "a[i]-b[i]",
                            Mul if b.len() != a.len() => &format!("a[i]*b[i/{width}u]"),
                            Mul => "a[i]*b[i]",
                            Div => "a[i]/b[i]",
                            Relu => "max(a[i],Scalar(0.0))",
                            Tanh => "tensor_tanh(a[i])",
                            Sqrt => "sqrt(a[i])",
                            Exp => "tensor_exp(a[i])",
                            ReluSlope => "select(Scalar(0.0),Scalar(1.0),a[i]>0.0)",
                            SqrtSlope => "0.5/a[i]",
                            TanhSlope => "4.0*t/((1.0+t)*(1.0+t))",
                            _ => unreachable!("handled reduction"),
                        };
                        let prefix = if op == TanhSlope {
                            "let t=tensor_exp(-2.0*abs(a[i]));"
                        } else {
                            ""
                        };
                        (a.len(), format!("{prefix} out[i]={expr};"))
                    }
                };
                src.push_str(&format!(
                    r#"
@compute @workgroup_size(64)
fn kernel(@builtin(global_invocation_id) index:vec3<u32>) {{
    let i = index.x;
    if (i < arrayLength(&out)) {{ {body} }}
}}
"#
                ));
                (len, (len as u32).div_ceil(64))
            }
        };
        if [a.len(), len]
            .into_iter()
            .any(|n| !(1..=1_048_576).contains(&n))
            || b.len() > 1_048_576
        {
            return Err("invalid GPU buffer length".into());
        }
        let encode = |v: &[f64]| -> Vec<u8> {
            match dtype {
                Dtype::F16 | Dtype::BF16 => unreachable!("checked GPU precision"),
                Dtype::F32 => v.iter().flat_map(|x| (*x as f32).to_le_bytes()).collect(),
                Dtype::F64 => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
            }
        };
        self.run_kernel(&src, &encode(a), &encode(b), len, groups, dtype)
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
        let left = input(a);
        let right = (!b.is_empty()).then(|| input(b));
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
        let mut entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: left.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: out.as_entire_binding(),
            },
        ];
        if let Some(input) = &right {
            entries.push(wgpu::BindGroupEntry {
                binding: 1,
                resource: input.as_entire_binding(),
            });
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(groups.min(65535), groups.div_ceil(65535), 1);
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
