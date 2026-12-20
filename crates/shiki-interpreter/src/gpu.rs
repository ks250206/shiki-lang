//! Only fixed kernels cross the device boundary. No guest code, handles
//! or host pointers are interpolated into shader text.
use crate::tensor::Kernel;
use shiki_syntax::Dtype;
use std::{cell::RefCell, sync::mpsc};
use wgpu::util::DeviceExt;

use crate::wgsl::Shader;
use std::{
    collections::HashMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};
use wgpu::BufferUsages as Usage;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Telemetry {
    pub host_to_device_uploads: usize,
    pub device_to_host_readbacks: usize,
    pub kernel_dispatches: usize,
    pub pipeline_compilations: usize,
    pub live_device_buffers: usize,
}

#[derive(Default)]
struct Counters {
    uploads: AtomicUsize,
    reads: AtomicUsize,
    dispatches: AtomicUsize,
    compilations: AtomicUsize,
    live: AtomicUsize,
}

struct Session {
    // Fields drop in declaration order. Keep the DX12 libraries alive until
    // the queue and device are gone, including for tensors returned to the host.
    queue: wgpu::Queue,
    device: wgpu::Device,
    _adapter: wgpu::Adapter,
    _instance: wgpu::Instance,
    stats: Counters,
}

type Pipeline = (wgpu::ComputePipeline, wgpu::BindGroupLayout);
type Key = (&'static str, Vec<(&'static str, u32)>);

struct Context {
    modules: RefCell<HashMap<&'static str, wgpu::ShaderModule>>,
    pipelines: RefCell<HashMap<Key, Pipeline>>,
    session: Arc<Session>,
}

pub fn telemetry() -> Telemetry {
    DEVICE.with_borrow(|d| {
        let Some(ctx) = d else {
            return Telemetry::default();
        };
        let stats = &ctx.session.stats;
        Telemetry {
            host_to_device_uploads: stats.uploads.load(Relaxed),
            device_to_host_readbacks: stats.reads.load(Relaxed),
            kernel_dispatches: stats.dispatches.load(Relaxed),
            pipeline_compilations: stats.compilations.load(Relaxed),
            live_device_buffers: stats.live.load(Relaxed),
        }
    })
}

thread_local! {static DEVICE:RefCell<Option<Context>>=const{ RefCell::new(None) };}

pub fn active() -> bool {
    DEVICE.with_borrow(Option::is_some)
}

pub(crate) fn supports(dtype: Dtype) -> bool {
    dtype == Dtype::F32
        || dtype == Dtype::F64
            && DEVICE.with_borrow(|d| {
                d.as_ref().is_some_and(|c| {
                    c.session
                        .device
                        .features()
                        .contains(wgpu::Features::SHADER_F64)
                })
            })
}

/// Reject narrow storage even for a program that only constructs or
/// inspects a tensor. F64 availability is decided at kernel dispatch.
pub fn check_core(program: &crate::ir::Verified<'_>) -> shiki_syntax::Fallible<()> {
    for f in &program.program().functions {
        for i in f.blocks.iter().flat_map(|b| &b.instructions) {
            if let crate::ir::IrTy::Tensor(d, _) = &i.result.ty
                && matches!(d.as_str(), "F16" | "BF16")
            {
                return Err(shiki_syntax::Diagnostic::new(
                    "SHK-B001",
                    i.result.span,
                    "GPU tensor operations require F32 or F64 (F64 requires SHADER_F64)",
                ));
            }
        }
    }
    Ok(())
}

pub fn with_device<T>(work: impl FnOnce(&str) -> T) -> Result<T, String> {
    if active() {
        return Err("nested GPU session".into());
    }
    if ["SHIKI_DISABLE_GPU_ADAPTER", "SHIKI_GPU_DISABLE_ADAPTER"]
        .iter()
        .any(|name| std::env::var_os(name).as_deref() == Some(std::ffi::OsStr::new("1")))
    {
        return Err("no compatible WebGPU adapter: disabled".into());
    }
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        flags: wgpu::InstanceFlags::empty(),
        backend_options: wgpu::BackendOptions {
            dx12: wgpu::Dx12BackendOptions {
                // Use the system compiler regardless of dxcompiler.dll on PATH.
                shader_compiler: wgpu::Dx12Compiler::Fxc,
                ..Default::default()
            },
            ..Default::default()
        },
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
    .map_err(|e| format!("no compatible WebGPU adapter: {e}"))?;
    // Never let wgpu's default panic handler unwind through a native entry.
    device.on_uncaptured_error(Arc::new(|_| {}));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            DEVICE.set(None);
        }
    }

    DEVICE.set(Some(Context {
        modules: Default::default(),
        pipelines: Default::default(),
        session: Arc::new(Session {
            queue,
            device,
            _adapter: adapter,
            _instance: instance,
            stats: Default::default(),
        }),
    }));
    let _reset = Reset;
    let name = format!("{} ({:?}, {:?})", info.name, info.backend, info.device_type);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&name)));
    if std::env::var_os("SHIKI_GPU_STATS").is_some() {
        eprintln!("{name} {:?}", telemetry());
    }
    match result {
        Ok(value) => {
            synchronize()?;
            Ok(value)
        }
        Err(e) => match e.downcast::<ReadError>() {
            Ok(err) => Err(err.0),
            Err(other) => std::panic::resume_unwind(other),
        },
    }
}

pub fn synchronize() -> Result<(), String> {
    with_context(|ctx| ctx.session.wait())
}
fn with_context<T>(f: impl FnOnce(&Context) -> Result<T, String>) -> Result<T, String> {
    DEVICE.with_borrow(|d| f(d.as_ref().ok_or("no active GPU device")?))
}

struct ReadError(String);
struct Buffer {
    raw: wgpu::Buffer,
    owner: Arc<Session>,
    dtype: Dtype,
}
impl Drop for Buffer {
    fn drop(&mut self) {
        self.raw.destroy();
        self.owner.stats.live.fetch_sub(1, Relaxed);
    }
}

// Immutable tensors have one authoritative copy and at most one mirror.
// Retain the creating queue so a returned value can outlive the active VM.
struct Storage {
    len: usize,
    host: OnceLock<Result<crate::science::HostValues, String>>,
    buffer: OnceLock<Arc<Buffer>>,
}
#[derive(Clone)]
pub struct Values(Arc<Storage>);
impl From<Vec<f64>> for Values {
    fn from(data: Vec<f64>) -> Self {
        Self::from(crate::science::HostValues::from(data))
    }
}
impl From<crate::science::HostValues> for Values {
    fn from(data: crate::science::HostValues) -> Self {
        Self(Arc::new(Storage {
            len: data.len(),
            host: Ok(data).into(),
            buffer: OnceLock::new(),
        }))
    }
}
impl Values {
    pub(crate) fn len(&self) -> usize {
        self.0.len
    }
    fn device(&self, ctx: &Context, dtype: Dtype) -> Arc<Buffer> {
        let upload = || {
            let bytes = match dtype {
                Dtype::F32 => self
                    .iter()
                    .flat_map(|x| (*x as f32).to_le_bytes())
                    .collect::<Vec<_>>(),
                Dtype::F64 => self.iter().flat_map(|x| x.to_le_bytes()).collect(),
                _ => unreachable!("checked GPU precision"),
            };
            ctx.upload(&bytes, dtype)
        };
        let buf = self.0.buffer.get_or_init(upload);
        if Arc::ptr_eq(&buf.owner, &ctx.session) && dtype == buf.dtype {
            buf.clone()
        } else {
            upload()
        }
    }
    pub fn packed(&self) -> Arc<crate::array::Packed> {
        self.host_values()
            .unwrap_or_else(|e| std::panic::resume_unwind(Box::new(ReadError(e))))
            .packed()
    }
    fn read(&self) -> Result<&[f64], String> {
        self.host_values().map(|v| &v[..])
    }
    fn host_values(&self) -> Result<&crate::science::HostValues, String> {
        self.0
            .host
            .get_or_init(|| {
                self.0
                    .buffer
                    .get()
                    .expect("resident tensor")
                    .read()
                    .map(Into::into)
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}
impl std::ops::Deref for Values {
    type Target = [f64];
    fn deref(&self) -> &Self::Target {
        // Infallible host APIs (notably Display and Eq) cannot return a
        // device error. Unwind to the owning GPU invocation, never fabricate data.
        self.read()
            .unwrap_or_else(|e| std::panic::resume_unwind(Box::new(ReadError(e))))
    }
}
impl std::fmt::Debug for Values {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self[..].fmt(f)
    }
}
impl PartialEq for Values {
    fn eq(&self, other: &Self) -> bool {
        self[..] == other[..]
    }
}

impl Session {
    fn wait(&self) -> Result<(), String> {
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}
impl Buffer {
    fn read(&self) -> Result<Vec<f64>, String> {
        let device = &self.owner.device;
        let size = self.raw.size();
        let dtype = self.dtype;
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: Usage::COPY_DST | Usage::MAP_READ,
            mapped_at_creation: false,
        });
        self.owner.stats.reads.fetch_add(1, Relaxed);
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&self.raw, 0, &read, 0, size);
        self.owner.queue.submit([encoder.finish()]);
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
        read.destroy();
        Ok(values)
    }
}

impl Context {
    fn keep(&self, raw: wgpu::Buffer, dtype: Dtype) -> Arc<Buffer> {
        self.session.stats.live.fetch_add(1, Relaxed);
        Arc::new(Buffer {
            owner: self.session.clone(),
            raw,
            dtype,
        })
    }
    fn upload(&self, bytes: &[u8], dtype: Dtype) -> Arc<Buffer> {
        self.session.stats.uploads.fetch_add(1, Relaxed);
        self.keep(
            self.session
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: None,
                    contents: bytes,
                    usage: Usage::STORAGE,
                }),
            dtype,
        )
    }
    fn pipeline(
        &self,
        src: &'static str,
        constants: &[(&'static str, u32)],
    ) -> Result<Pipeline, String> {
        let key = (src, constants.to_vec());
        if let Some(pair) = self.pipelines.borrow().get(&key) {
            return Ok(pair.clone());
        }
        let device = &self.session.device;
        // Backend compiler/linker failures are Internal, even for valid WGSL.
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = self
            .modules
            .borrow_mut()
            .entry(src)
            .or_insert_with(|| {
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("shiki tensor"),
                    source: wgpu::ShaderSource::Wgsl(src.into()),
                })
            })
            .clone();
        let overrides = constants
            .iter()
            .map(|&(name, n)| (name, f64::from(n)))
            .collect::<Vec<_>>();
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("kernel"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &overrides,
                ..Default::default()
            },
            cache: None,
        });
        // Pop every scope in reverse order before propagating any error.
        let errors = [validation, internal, oom].map(|scope| pollster::block_on(scope.pop()));
        if let Some(err) = errors.into_iter().flatten().next() {
            return Err(err.to_string());
        }
        self.session.stats.compilations.fetch_add(1, Relaxed);
        let layout = pipeline.get_bind_group_layout(0);
        let pair = (pipeline, layout);
        self.pipelines.borrow_mut().insert(key, pair.clone());
        Ok(pair)
    }
    fn dispatch(
        &self,
        src: &'static str,
        constants: &[(&'static str, u32)],
        inputs: &[Arc<Buffer>],
        len: usize,
        groups: u32,
        dtype: Dtype,
    ) -> Result<Values, String> {
        let device = &self.session.device;
        let limit = device.limits().max_storage_buffer_binding_size;
        let word = if dtype == Dtype::F32 { 4 } else { 8 };
        if !(1..=1_048_576).contains(&len)
            || groups == 0
            || groups.div_ceil(65535) > device.limits().max_compute_workgroups_per_dimension
            || (len * word) as u64 > limit
            || inputs
                .iter()
                .any(|b| b.raw.size() > limit || b.raw.size() == 0)
        {
            return Err("invalid GPU buffer or dispatch size".into());
        }
        let (pipeline, layout) = self.pipeline(src, constants)?;
        let out = self.keep(
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: (len * word) as u64,
                usage: Usage::STORAGE | Usage::COPY_SRC,
                mapped_at_creation: false,
            }),
            dtype,
        );
        let entries = inputs
            .iter()
            .zip([0, 1, 3])
            .map(|(buf, binding)| wgpu::BindGroupEntry {
                binding,
                resource: buf.raw.as_entire_binding(),
            })
            .chain([wgpu::BindGroupEntry {
                binding: 2,
                resource: out.raw.as_entire_binding(),
            }])
            .collect::<Vec<_>>();
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &entries,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(groups.min(65535), groups.div_ceil(65535), 1);
        }
        self.session.queue.submit([encoder.finish()]);
        self.session.stats.dispatches.fetch_add(1, Relaxed);
        Ok(Values(Arc::new(Storage {
            len,
            host: OnceLock::new(),
            buffer: out.into(),
        })))
    }
}

pub(crate) fn run(
    dtype: Dtype,
    shader: Shader,
    args: &[&Values],
    dims: &[usize],
) -> Result<Values, String> {
    if !supports(dtype) {
        return Err("GPU supports F32 or F64 with SHADER_F64 only".into());
    }
    if args.iter().any(|v| !(1..=1_048_576).contains(&v.len())) {
        return Err("invalid GPU buffer length".into());
    }
    let mut constants = Vec::new();
    let mut len = args[0].len();
    let mut groups = None;
    match *dims {
        [m, k, n] => {
            if m.checked_mul(k) != Some(len)
                || k.checked_mul(n) != Some(args[1].len())
                || args.get(2).is_some_and(|c| c.len() != n)
            {
                return Err("invalid GPU matrix dimensions".into());
            }
            len = m.checked_mul(n).ok_or("invalid matrix size")?;
            constants.extend([("k", k as u32), ("n", n as u32)]);
        }
        [width] => {
            if width == 0 || !len.is_multiple_of(width) {
                return Err("invalid GPU row width".into());
            }
            constants.push(("width", width as u32));
            if shader != Shader::RowMul {
                groups = Some(len / width)
            }
            if matches!(shader, Shader::Sum | Shader::Mean | Shader::Max) {
                len /= width
            }
        }
        [] => {}
        _ => return Err("invalid GPU dimensions".into()),
    }
    with_context(|ctx| {
        let inputs = args
            .iter()
            .map(|v| v.device(ctx, dtype))
            .collect::<Vec<_>>();
        ctx.dispatch(
            shader.source(dtype),
            &constants,
            &inputs,
            len,
            groups.unwrap_or_else(|| len.div_ceil(64)) as u32,
            dtype,
        )
    })
}

pub(crate) fn kernel(
    dtype: Dtype,
    op: Kernel,
    a: &Values,
    b: Option<&Values>,
    width: usize,
) -> Result<Values, String> {
    let broadcast = op == Kernel::Mul && b.is_some_and(|v| v.len() != a.len());
    use Kernel::*;
    let shader = match op {
        Add => Shader::Add,
        Sub => Shader::Sub,
        Mul if broadcast => Shader::RowMul,
        Mul => Shader::Mul,
        Div => Shader::Div,
        Relu => Shader::Relu,
        Tanh => Shader::Tanh,
        Exp => Shader::Exp,
        Log => Shader::Log,
        Sqrt => Shader::Sqrt,
        Sum => Shader::Sum,
        Mean => Shader::Mean,
        Max => Shader::Max,
        Softmax => Shader::Softmax,
        ReluSlope => Shader::ReluSlope,
        TanhSlope => Shader::TanhSlope,
        SqrtSlope => Shader::SqrtSlope,
        MaxWeight => Shader::MaxWeight,
        SoftmaxGrad => Shader::SoftmaxGrad,
    };
    let dims = if op.rows() || broadcast {
        std::slice::from_ref(&width)
    } else {
        &[]
    };
    match b {
        Some(b) => run(dtype, shader, &[a, b], dims),
        None => run(dtype, shader, &[a], dims),
    }
}

// Host-vector entry points are used for tape arithmetic and packed inference.
pub(crate) fn compute(
    dtype: Dtype,
    op: Kernel,
    a: &[f64],
    b: &[f64],
    width: usize,
) -> Result<Vec<f64>, String> {
    let rhs = (!b.is_empty()).then(|| Values::from(b.to_vec()));
    Ok(kernel(dtype, op, &a.to_vec().into(), rhs.as_ref(), width)?
        .read()?
        .to_vec())
}
pub(crate) fn matmul(
    dtype: Dtype,
    a: &[f64],
    b: &[f64],
    dims: [usize; 3],
) -> Result<Vec<f64>, String> {
    Ok(run(
        dtype,
        Shader::Matmul,
        &[&a.to_vec().into(), &b.to_vec().into()],
        &dims,
    )?
    .read()?
    .to_vec())
}
fn packed(
    src: &'static str,
    a: &[u8],
    b: &[u8],
    n: usize,
    groups: u32,
) -> Result<Vec<f64>, String> {
    with_context(|ctx| {
        if [a, b].iter().any(|bytes| {
            bytes.is_empty()
                || !bytes.len().is_multiple_of(4)
                || bytes.len()
                    > ctx.session.device.limits().max_storage_buffer_binding_size as usize
        }) {
            return Err("invalid GPU buffer or dispatch size".into());
        }
        let inputs = [a, b].map(|bytes| ctx.upload(bytes, Dtype::F32));
        Ok(ctx
            .dispatch(src, &[], &inputs, n, groups, Dtype::F32)?
            .read()?
            .to_vec())
    })
}
pub(crate) fn inference(weights: &[u8], params: &[u8], vocab: usize) -> Result<Vec<f64>, String> {
    packed(crate::wgsl::INFERENCE, weights, params, vocab, 1)
}
pub(crate) fn attention(
    input: &[u8],
    params: &[u8],
    n: usize,
    groups: u32,
) -> Result<Vec<f64>, String> {
    packed(crate::wgsl::ATTENTION, input, params, n, groups)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a WebGPU adapter"]
    fn reductions_handle_short_negative_rows_and_padded_dispatch() {
        with_device(|_| {
            // Only the first workgroup in the second dispatch row is valid.
            let rows = 65_536;
            let a = Values::from(vec![-3.0; rows * 2]);
            for (shader, expected) in [
                (Shader::Sum, -6.0),
                (Shader::Mean, -3.0),
                (Shader::Max, -3.0),
            ] {
                let result = run(Dtype::F32, shader, &[&a], &[2]).unwrap();
                assert_eq!(result.len(), rows);
                assert!(result.iter().all(|&x| x == expected), "{shader:?}");
            }
            for shader in [Shader::MaxWeight, Shader::Softmax] {
                let result = run(Dtype::F32, shader, &[&a], &[2]).unwrap();
                assert_eq!(result.len(), a.len());
                assert!(result.iter().all(|&x| x == 0.5), "{shader:?}");
            }
            let probabilities = Values::from(vec![0.5; rows * 2]);
            let grad = run(Dtype::F32, Shader::SoftmaxGrad, &[&probabilities, &a], &[2]).unwrap();
            assert_eq!(grad.len(), a.len());
            assert!(grad.iter().all(|&x| x == 0.0));
        })
        .unwrap();
    }

    #[test]
    #[ignore = "requires a WebGPU adapter"]
    fn pipeline_errors_do_not_poison_the_session() {
        with_device(|_| {
            let err = with_context(|ctx| ctx.pipeline("invalid shader", &[])).unwrap_err();
            assert!(!err.is_empty());
            assert_eq!(telemetry().pipeline_compilations, 0);
            let a = Values::from(vec![1.0]);
            let result = run(Dtype::F32, Shader::Add, &[&a, &a], &[]).unwrap();
            assert_eq!(&result[..], &[2.0]);
        })
        .unwrap();
    }

    #[test]
    #[ignore = "requires a WebGPU adapter"]
    fn host_inspection_after_return_shares_one_readback() {
        let (result, session) = with_device(|_| {
            let a = Values::from(vec![1.25, -2.5]);
            let result = run(Dtype::F32, Shader::Add, &[&a, &a], &[]).unwrap();
            assert_eq!(telemetry().device_to_host_readbacks, 0);
            let session = result.0.buffer.get().unwrap().owner.clone();
            (result, session)
        })
        .unwrap();
        let alias = result.clone();
        assert_eq!(session.stats.live.load(Relaxed), 1);
        assert_eq!(session.stats.reads.load(Relaxed), 0);
        assert_eq!(format!("{alias:?}"), "[2.5, -5.0]");
        assert_eq!(alias, result);
        drop(result);
        assert_eq!(alias[1].to_bits(), (-5.0f64).to_bits());
        assert_eq!(session.stats.reads.load(Relaxed), 1);
        drop(alias);
        assert_eq!(session.stats.live.load(Relaxed), 0);
    }
}
