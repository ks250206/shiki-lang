//! Closed shader catalogue (ADRs 0340, 0341). All WGSL, including precision
//! specializations and reduction bodies, is concatenated at compile time.
//! Guest dimensions are numeric pipeline overrides, never shader source.
use shiki_syntax::Dtype;

pub const INFERENCE: &str = include_str!("inference.wgsl");
pub const ATTENTION: &str = include_str!("multi_head.wgsl");

macro_rules! element {
    ($body:expr) => {
        concat!(
            r#"
@compute @workgroup_size(64)
fn kernel(@builtin(global_invocation_id) index:vec3<u32>) {
    let i = index.x;
    if (i < arrayLength(&out)) { "#,
            $body,
            " }\n}\n"
        )
    };
}

// A plain "let p = a * b" permits contraction with the next add on
// Metal. Make the rounded product visible to a different invocation,
// without a second dispatch or a host transfer. The rotation covers
// each output once, even for a partially filled final workgroup.
macro_rules! rounded_add {
    ($product:expr, $sum:literal) => {
        concat!(
            r#"
var<workgroup> products: array<Scalar,64>;
@compute @workgroup_size(64)
fn kernel(@builtin(global_invocation_id) index:vec3<u32>) {
    let i = index.x;
    let lane = i % 64u;
    if (i < arrayLength(&out)) { "#,
            $product,
            r#" }
    workgroupBarrier();
    let next = (lane + 1u) % 64u;
    let j = i - lane + next;
    if (j < arrayLength(&out)) { "#,
            $sum,
            " }\n}\n"
        )
    };
}

macro_rules! dot {
    () => {
        r#"
    let row = i / n;
    let col = i % n;
    var sum: Scalar = 0.0;
    for (var t = 0u; t < k; t++) {
        sum += a[row * k + t] * b[t * n + col];
    }
    "#
    };
}

macro_rules! product {
    () => {
        concat!(
            "override k: u32; override n: u32;\n",
            element!(concat!(dot!(), "out[i]=sum;"))
        )
    };
    ($result:literal) => {
        concat!(
            "override k: u32; override n: u32;\n",
            rounded_add!(concat!(dot!(), "products[lane]=sum;"), $result)
        )
    };
}

macro_rules! row {
    ($body:expr) => {
        concat!(
            "override width: u32;\n",
            include_str!("reduce.wgsl"),
            $body,
            "\n}\n"
        )
    };
}
macro_rules! reduce {
    ($prefix:literal, $update:literal, $result:literal) => {
        row!(concat!(
            $prefix,
            r#"
    var value: Scalar = 0.0;
    if (valid) {
        for (var j=lane; j<width; j+=64u) {
            let i=start+j;
            value += "#,
            $update,
            r#";
        }
    }
    let total = combine(lane,value,false);
    if (valid) { "#,
            $result,
            " }"
        ))
    };
}

macro_rules! source {
    ($scalar:literal, $math:expr, $body:expr) => {
        concat!(
            "alias Scalar = ",
            $scalar,
            r#";
@group(0) @binding(0) var<storage,read> a: array<Scalar>;
@group(0) @binding(1) var<storage,read> b: array<Scalar>;
@group(0) @binding(2) var<storage,read_write> out: array<Scalar>;
@group(0) @binding(3) var<storage,read> c: array<Scalar>;
"#,
            $math,
            $body
        )
    };
}
macro_rules! exp32 {
    () => {
        r#"
fn tensor_exp(x:f32) -> f32 { return exp(x); }
fn tensor_tanh(x:f32) -> f32 {
    if (abs(x) < 0.25) { return tanh(x); }
    let t = exp(-2.0 * abs(x));
    let y = (1.0-t)/(1.0+t);
    return select(y,-y,x<0.0);
}
"#
    };
}
macro_rules! kernels {
    ($($name:ident => $body:expr $(, $single:expr, $double:expr)?;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub(crate) enum Shader { $($name,)* }
        impl Shader {
            pub(crate) fn source(self, dtype: Dtype) -> &'static str {
                match (self, dtype) {
                    $((Self::$name, Dtype::F32) => source!("f32", concat!($($single)?), $body),
                      (Self::$name, Dtype::F64) => source!("f64", concat!($($double)?), $body),)*
                    _ => unreachable!("checked GPU precision"),
                }
            }
        }
        pub fn catalogue() -> std::collections::BTreeMap<&'static str, &'static str> {
            std::collections::BTreeMap::from([
                ("Inference", INFERENCE), ("Attention", ATTENTION),
                $((concat!("F32.",stringify!($name)),Shader::$name.source(Dtype::F32)),
                  (concat!("F64.",stringify!($name)),Shader::$name.source(Dtype::F64)),)*
            ])
        }
    };
}
kernels! {
    Add => element!("out[i]=a[i]+b[i];");
    Sub => element!("out[i]=a[i]-b[i];");
    Mul => element!("out[i]=a[i]*b[i];");
    RowMul => concat!("override width: u32;",element!("out[i]=a[i]*b[i/width];"));
    Div => element!("out[i]=a[i]/b[i];");
    Relu => element!("out[i]=max(a[i],Scalar(0.0));");
    Tanh => element!("out[i]=tensor_tanh(a[i]);"), exp32!(), include_str!("exp64.wgsl");
    Exp => element!("out[i]=tensor_exp(a[i]);"), exp32!(), include_str!("exp64.wgsl");
    Log => element!("out[i]=tensor_log(a[i]);"), "fn tensor_log(x:f32) -> f32 { return log(x); }", include_str!("log64.wgsl");
    Sqrt => element!("out[i]=sqrt(a[i]);");
    ReluSlope => element!("out[i]=select(Scalar(0.0),Scalar(1.0),a[i]>0.0);");
    SqrtSlope => element!("out[i]=0.5/a[i];");
    TanhSlope => element!("let t=tensor_exp(-2.0*abs(a[i])); out[i]=4.0*t/((1.0+t)*(1.0+t));"), exp32!(), include_str!("exp64.wgsl");
    Sum => reduce!("","a[i]","if (lane==0u) { out[row]=total; }");
    Mean => reduce!("","a[i]","if (lane==0u) { out[row]=total/Scalar(width); }");
    Max => row!("let peak = maximum(lane,start,valid); if (valid && lane==0u) { out[row] = peak; }");
    SoftmaxGrad => reduce!("","a[i]*b[i]","for (var j=lane; j<width; j+=64u) { let i=start+j; out[i]=a[i]*(b[i]-total); }");
    Softmax => reduce!("let peak = maximum(lane,start,valid);","tensor_exp(a[i]-peak)","for (var j=lane; j<width; j+=64u) { let i=start+j; out[i]=tensor_exp(a[i]-peak)/total; }"), exp32!(), include_str!("exp64.wgsl");
    MaxWeight => reduce!("let peak = maximum(lane,start,valid);","select(Scalar(0.0),Scalar(1.0),a[i]==peak)","for (var j=lane; j<width; j+=64u) { let i=start+j; out[i]=select(Scalar(0.0),Scalar(1.0)/total,a[i]==peak); }");
    Matmul => product!();
    AddBias => element!("out[i]=a[i]+b[i%arrayLength(&b)];");
    MatmulBias => product!("out[j]=products[next]+c[j%n];");
    MatmulBiasRelu => product!("out[j]=max(products[next]+c[j%n],Scalar(0.0));");
    MatmulBiasTanh => product!("out[j]=tensor_tanh(products[next]+c[j%n]);"), exp32!(), include_str!("exp64.wgsl");
    AddRelu => element!("out[i]=max(a[i]+b[i],Scalar(0.0));");
    AddTanh => element!("out[i]=tensor_tanh(a[i]+b[i]);"), exp32!(), include_str!("exp64.wgsl");
    MulAdd => rounded_add!("products[lane]=a[i]*b[i];", "out[j]=products[next]+c[j];");
    MulAddRelu => rounded_add!("products[lane]=a[i]*b[i];", "out[j]=max(products[next]+c[j],Scalar(0.0));");
}
