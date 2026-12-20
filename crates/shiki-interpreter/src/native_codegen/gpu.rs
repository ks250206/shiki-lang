//! ADR 0339. Native entry for the fixed-kernel provider. The only reference
//! into the program is a relocation to an immutable, length-delimited image.
use super::*;
use cranelift_codegen::ir::InstBuilder;
use cranelift_module::{DataDescription, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};

pub fn gpu_object(image: Vec<u8>, frames: Vec<u8>) -> Result<Vec<u8>, Error> {
    let isa = object_isa().map_err(Error::Verification)?;
    let mut m = ObjectModule::new(ObjectBuilder::new(isa, "shiki", default_libcall_names())?);
    let len = image.len();
    let mut data = |name, linkage, bytes: Vec<u8>| {
        let id = m.declare_data(name, linkage, false, false)?;
        let mut desc = DataDescription::new();
        desc.define(bytes.into_boxed_slice());
        desc.set_align(4);
        m.define_data(id, &desc)?;
        Ok::<_, Error>(id)
    };
    data(
        "shiki_program_abi_version",
        Linkage::Export,
        abi::VERSION.to_ne_bytes().to_vec(),
    )?;
    data("shiki_program_frames", Linkage::Export, frames)?;
    let image = data("shiki_gpu_image", Linkage::Local, image)?;
    let p = m.isa().pointer_type();
    let mut ctx = m.make_context();
    ctx.func.signature.params.extend([AbiParam::new(p); 2]);
    ctx.func.signature.returns.push(AbiParam::new(I32));
    let entry = m.declare_function("shiki_program_main", Linkage::Export, &ctx.func.signature)?;
    let run = m.declare_function("shiki_rt_gpu", Linkage::Import, &ctx.func.signature)?;
    let mut fb = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut fb);
    let block = b.create_block();
    b.append_block_params_for_function_params(block);
    b.switch_to_block(block);
    let payload = m.declare_data_in_func(image, b.func);
    let ptr = b.ins().symbol_value(p, payload);
    let size = b.ins().iconst(p, len as i64);
    let callee = m.declare_func_in_func(run, b.func);
    let call = b.ins().call(callee, &[ptr, size]);
    let status = b.inst_results(call)[0];
    b.ins().return_(&[status]);
    b.seal_all_blocks();
    b.finalize(m.target_config());
    m.define_function(entry, &mut ctx)?;
    m.finish()
        .emit()
        .map_err(|e| Error::Verification(e.to_string()))
}
