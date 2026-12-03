//! Integration test for calls from generated Cranelift code into the
//! standalone scalar runtime shared library.

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use crate::cranelift_runtime_value::{
        hl_cranelift_context_create, hl_cranelift_context_destroy, hl_cranelift_context_last_error,
        HlCraneliftContext, HlCraneliftValue, HL_RUNTIME_RESOURCE_LIMIT,
    };
    use cranelift_codegen::ir::{types, AbiParam, InstBuilder};
    use cranelift_codegen::settings::{self, Configurable};
    use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
    use cranelift_module::{default_libcall_names, Linkage, Module};
    use cranelift_object::{ObjectBuilder, ObjectModule};
    use std::ffi::{c_void, CString};
    use std::os::raw::c_char;
    use std::path::Path;
    use std::process::Command;

    fn emit_forwarding_object(output: &Path) -> Result<(), String> {
        let mut flag_builder = settings::builder();
        flag_builder.set("is_pic", "true").map_err(|error| error.to_string())?;
        let flags = settings::Flags::new(flag_builder);
        let isa_builder = cranelift_native::builder().map_err(|error| error.to_string())?;
        let isa = isa_builder.finish(flags).map_err(|error| error.to_string())?;
        let object_builder = ObjectBuilder::new(
            isa,
            b"hacklang-cranelift-runtime-link",
            default_libcall_names(),
        ).map_err(|error| error.to_string())?;
        let mut module = ObjectModule::new(object_builder);
        let pointer = module.target_config().pointer_type();

        let mut helper_signature = module.make_signature();
        helper_signature.params.push(AbiParam::new(pointer));
        helper_signature.params.push(AbiParam::new(pointer));
        helper_signature.params.push(AbiParam::new(pointer));
        helper_signature.returns.push(AbiParam::new(types::I32));
        let helper = module.declare_function(
            "hl_cranelift_number_add",
            Linkage::Import,
            &helper_signature,
        ).map_err(|error| error.to_string())?;

        let mut entry_signature = module.make_signature();
        entry_signature.params.push(AbiParam::new(pointer));
        entry_signature.params.push(AbiParam::new(pointer));
        entry_signature.params.push(AbiParam::new(pointer));
        entry_signature.returns.push(AbiParam::new(types::I32));
        let entry = module.declare_function("hl_entry", Linkage::Export, &entry_signature)
            .map_err(|error| error.to_string())?;

        let mut step_signature = module.make_signature();
        step_signature.params.push(AbiParam::new(pointer));
        step_signature.returns.push(AbiParam::new(types::I32));
        let step_helper = module.declare_function(
            "hl_cranelift_context_consume_step",
            Linkage::Import,
            &step_signature,
        ).map_err(|error| error.to_string())?;
        let step_entry = module.declare_function("hl_consume_step", Linkage::Export, &step_signature)
            .map_err(|error| error.to_string())?;

        let frontend_config = module.target_config();
        let mut context = module.make_context();
        context.func.signature = entry_signature;
        let mut builder_context = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
            let block = builder.create_block();
            builder.append_block_params_for_function_params(block);
            builder.switch_to_block(block);
            builder.seal_block(block);
            let arguments = builder.block_params(block).to_vec();
            let local_helper = module.declare_func_in_func(helper, builder.func);
            let call = builder.ins().call(local_helper, &arguments);
            let status = builder.inst_results(call)[0];
            builder.ins().return_(&[status]);
            builder.finalize(frontend_config);
        }

        module.define_function(entry, &mut context).map_err(|error| error.to_string())?;
        module.clear_context(&mut context);

        let mut array_len_signature = module.make_signature();
        array_len_signature.params.push(AbiParam::new(pointer));
        array_len_signature.params.push(AbiParam::new(pointer));
        array_len_signature.params.push(AbiParam::new(pointer));
        array_len_signature.returns.push(AbiParam::new(types::I32));
        let array_len_helper = module.declare_function(
            "hl_cranelift_array_len",
            Linkage::Import,
            &array_len_signature,
        ).map_err(|error| error.to_string())?;
        let array_len_entry = module.declare_function(
            "hl_array_len",
            Linkage::Export,
            &array_len_signature,
        ).map_err(|error| error.to_string())?;

        let frontend_config = module.target_config();
        let mut array_len_context = module.make_context();
        array_len_context.func.signature = array_len_signature;
        let mut array_len_builder_context = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut array_len_context.func, &mut array_len_builder_context);
            let block = builder.create_block();
            builder.append_block_params_for_function_params(block);
            builder.switch_to_block(block);
            builder.seal_block(block);
            let arguments = builder.block_params(block).to_vec();
            let local_helper = module.declare_func_in_func(array_len_helper, builder.func);
            let call = builder.ins().call(local_helper, &arguments);
            let status = builder.inst_results(call)[0];
            builder.ins().return_(&[status]);
            builder.finalize(frontend_config);
        }
        module.define_function(array_len_entry, &mut array_len_context)
            .map_err(|error| error.to_string())?;
        module.clear_context(&mut array_len_context);

        let frontend_config = module.target_config();
        let mut step_context = module.make_context();
        step_context.func.signature = step_signature;
        let mut step_builder_context = FunctionBuilderContext::new();
        {
            let mut builder = FunctionBuilder::new(&mut step_context.func, &mut step_builder_context);
            let block = builder.create_block();
            builder.append_block_params_for_function_params(block);
            builder.switch_to_block(block);
            builder.seal_block(block);
            let arguments = builder.block_params(block).to_vec();
            let local_helper = module.declare_func_in_func(step_helper, builder.func);
            let call = builder.ins().call(local_helper, &arguments);
            let status = builder.inst_results(call)[0];
            builder.ins().return_(&[status]);
            builder.finalize(frontend_config);
        }
        module.define_function(step_entry, &mut step_context).map_err(|error| error.to_string())?;
        module.clear_context(&mut step_context);

        let object = module.finish().object.write().map_err(|error| error.to_string())?;
        std::fs::write(output, object).map_err(|error| error.to_string())
    }

    #[link(name = "dl")]
    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> i32;
    }

    #[test]
    #[ignore = "requires the standalone Cranelift runtime; invoked explicitly by CI"]
    fn generated_cranelift_object_calls_standalone_runtime_and_returns_13() {
        let runtime_dir = std::env::current_dir()
            .expect("repository working directory")
            .join("target/cranelift-runtime/release");
        let runtime = runtime_dir.join("libhacklang_cranelift_runtime.so");
        assert!(runtime.is_file(), "standalone runtime was not built: {}", runtime.display());

        let stem = format!("hacklang-cranelift-runtime-link-{}", std::process::id());
        let object = std::env::temp_dir().join(format!("{stem}.o"));
        let shared = std::env::temp_dir().join(format!("{stem}.so"));
        let _ = std::fs::remove_file(&object);
        let _ = std::fs::remove_file(&shared);
        emit_forwarding_object(&object).expect("emit Cranelift object");

        let link = Command::new("ld")
            .arg("-shared")
            .arg("-o")
            .arg(&shared)
            .arg(&object)
            .arg("-L")
            .arg(&runtime_dir)
            .arg("-lhacklang_cranelift_runtime")
            .arg("-rpath")
            .arg(&runtime_dir)
            .output()
            .expect("invoke system linker");
        assert!(
            link.status.success(),
            "ld failed: {}",
            String::from_utf8_lossy(&link.stderr)
        );

        let library_path = CString::new(shared.to_string_lossy().as_bytes()).unwrap();
        let symbol = CString::new("hl_entry").unwrap();
        let handle = unsafe { dlopen(library_path.as_ptr(), 2) };
        assert!(!handle.is_null(), "dlopen failed for generated object");
        let address = unsafe { dlsym(handle, symbol.as_ptr()) };
        assert!(!address.is_null(), "generated hl_entry symbol missing");
        let entry: unsafe extern "C" fn(
            *const HlCraneliftValue,
            *const HlCraneliftValue,
            *mut HlCraneliftValue,
        ) -> i32 = unsafe { std::mem::transmute(address) };

        let left = HlCraneliftValue::number(6.0);
        let right = HlCraneliftValue::number(7.0);
        let mut output = HlCraneliftValue::boolean(false);
        let status = unsafe { entry(&left, &right, &mut output) };
        assert_eq!(status, 0);
        assert_eq!(output.as_number(), Some(13.0));

        let step_symbol = CString::new("hl_consume_step").unwrap();
        let step_address = unsafe { dlsym(handle, step_symbol.as_ptr()) };
        assert!(!step_address.is_null(), "generated hl_consume_step symbol missing");
        let consume_step: unsafe extern "C" fn(*mut HlCraneliftContext) -> i32 =
            unsafe { std::mem::transmute(step_address) };
        let mut runtime_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(2, 1024, &mut runtime_context), 0);
        let array_len_symbol = CString::new("hl_array_len").unwrap();
        let array_len_address = unsafe { dlsym(handle, array_len_symbol.as_ptr()) };
        assert!(!array_len_address.is_null(), "generated hl_array_len symbol missing");
        let array_len: unsafe extern "C" fn(
            *mut HlCraneliftContext,
            *const HlCraneliftValue,
            *mut usize,
        ) -> i32 = unsafe { std::mem::transmute(array_len_address) };
        let array_items = [HlCraneliftValue::number(3.0), HlCraneliftValue::number(5.0)];
        let mut array_value = HlCraneliftValue::boolean(false);
        assert_eq!(
            crate::cranelift_runtime_value::hl_cranelift_array_new(
                runtime_context, array_items.as_ptr(), array_items.len(), &mut array_value
            ),
            0
        );
        let mut array_length = 0usize;
        assert_eq!(unsafe { array_len(runtime_context, &array_value, &mut array_length) }, 0);
        assert_eq!(array_length, 2);

        assert_eq!(unsafe { consume_step(runtime_context) }, 0);
        assert_eq!(unsafe { consume_step(runtime_context) }, 0);
        assert_eq!(unsafe { consume_step(runtime_context) }, HL_RUNTIME_RESOURCE_LIMIT);
        let mut message = [0u8; 128];
        let mut message_length = 0usize;
        let mut error_code = 0i32;
        assert_eq!(
            hl_cranelift_context_last_error(
                runtime_context, message.as_mut_ptr(), message.len(),
                &mut message_length, &mut error_code
            ),
            0
        );
        assert_eq!(error_code, HL_RUNTIME_RESOURCE_LIMIT);
        assert_eq!(&message[..message_length], b"evaluation step budget exceeded");
        assert_eq!(hl_cranelift_context_destroy(runtime_context), 0);

        // Execute the actual HIR aggregate object, not only a forwarding stub.
        let hir_object = std::env::temp_dir().join(format!("{stem}-hir.o"));
        let hir_shared = std::env::temp_dir().join(format!("{stem}-hir.so"));
        let hir_expression = crate::hir::Expression {
            id: crate::hir::ExprId(2),
            kind: crate::hir::ExprKind::Length(Box::new(crate::hir::Expression {
                id: crate::hir::ExprId(1),
                kind: crate::hir::ExprKind::Array(vec![
                    crate::hir::Expression { id: crate::hir::ExprId(0), kind: crate::hir::ExprKind::Number(3.0) },
                    crate::hir::Expression { id: crate::hir::ExprId(3), kind: crate::hir::ExprKind::Bool(true) },
                ]),
            })),
        };
        crate::cranelift_aggregates::emit_array_length_object(&hir_expression, &hir_object)
            .expect("emit actual HIR aggregate object");
        let hir_link = Command::new("ld")
            .arg("-shared").arg("-o").arg(&hir_shared).arg(&hir_object)
            .arg("-L").arg(&runtime_dir).arg("-lhacklang_cranelift_runtime")
            .arg("-rpath").arg(&runtime_dir).output().expect("link HIR object");
        assert!(hir_link.status.success(), "HIR object link failed: {}",
            String::from_utf8_lossy(&hir_link.stderr));
        let hir_path = CString::new(hir_shared.to_string_lossy().as_bytes()).unwrap();
        let hir_handle = unsafe { dlopen(hir_path.as_ptr(), 2) };
        assert!(!hir_handle.is_null(), "dlopen failed for HIR aggregate object");
        let hir_entry_name = CString::new("hl_entry").unwrap();
        let hir_entry_address = unsafe { dlsym(hir_handle, hir_entry_name.as_ptr()) };
        assert!(!hir_entry_address.is_null(), "HIR hl_entry symbol missing");
        let hir_entry: unsafe extern "C" fn(*mut HlCraneliftContext, *mut usize) -> i32 =
            unsafe { std::mem::transmute(hir_entry_address) };
        let mut hir_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 4096, &mut hir_context), 0);
        let mut hir_length = usize::MAX;
        assert_eq!(unsafe { hir_entry(hir_context, &mut hir_length) }, 0);
        assert_eq!(hir_length, 2);
        assert_eq!(hl_cranelift_context_destroy(hir_context), 0);

        // The empty-array path must also execute correctly.
        let empty_expression = crate::hir::Expression {
            id: crate::hir::ExprId(5),
            kind: crate::hir::ExprKind::Length(Box::new(crate::hir::Expression {
                id: crate::hir::ExprId(4), kind: crate::hir::ExprKind::Array(vec![]),
            })),
        };
        let empty_object = std::env::temp_dir().join(format!("{stem}-empty.o"));
        let empty_shared = std::env::temp_dir().join(format!("{stem}-empty.so"));
        crate::cranelift_aggregates::emit_array_length_object(&empty_expression, &empty_object)
            .expect("emit empty-array HIR object");
        let empty_link = Command::new("ld")
            .arg("-shared").arg("-o").arg(&empty_shared).arg(&empty_object)
            .arg("-L").arg(&runtime_dir).arg("-lhacklang_cranelift_runtime")
            .arg("-rpath").arg(&runtime_dir).output().expect("link empty-array object");
        assert!(empty_link.status.success(), "empty-array object link failed: {}",
            String::from_utf8_lossy(&empty_link.stderr));
        let empty_path = CString::new(empty_shared.to_string_lossy().as_bytes()).unwrap();
        let empty_handle = unsafe { dlopen(empty_path.as_ptr(), 2) };
        assert!(!empty_handle.is_null(), "dlopen failed for empty-array object");
        let empty_address = unsafe { dlsym(empty_handle, hir_entry_name.as_ptr()) };
        assert!(!empty_address.is_null(), "empty-array hl_entry symbol missing");
        let empty_entry: unsafe extern "C" fn(*mut HlCraneliftContext, *mut usize) -> i32 =
            unsafe { std::mem::transmute(empty_address) };
        let mut empty_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 4096, &mut empty_context), 0);
        let mut empty_length = usize::MAX;
        assert_eq!(unsafe { empty_entry(empty_context, &mut empty_length) }, 0);
        assert_eq!(empty_length, 0);
        assert_eq!(hl_cranelift_context_destroy(empty_context), 0);

        // Execute actual HIR array-index lowering through the standalone runtime.
        let index_expression = crate::hir::Expression {
            id: crate::hir::ExprId(12),
            kind: crate::hir::ExprKind::Index {
                target: Box::new(crate::hir::Expression {
                    id: crate::hir::ExprId(10),
                    kind: crate::hir::ExprKind::Array(vec![
                        crate::hir::Expression { id: crate::hir::ExprId(8), kind: crate::hir::ExprKind::Number(3.0) },
                        crate::hir::Expression { id: crate::hir::ExprId(9), kind: crate::hir::ExprKind::Bool(true) },
                    ]),
                }),
                index: Box::new(crate::hir::Expression {
                    id: crate::hir::ExprId(11), kind: crate::hir::ExprKind::Number(1.0),
                }),
            },
        };
        let index_object = std::env::temp_dir().join(format!("{stem}-index.o"));
        let index_shared = std::env::temp_dir().join(format!("{stem}-index.so"));
        crate::cranelift_aggregates::emit_array_index_object(&index_expression, &index_object)
            .expect("emit array-index HIR object");
        let index_link = Command::new("ld")
            .arg("-shared").arg("-o").arg(&index_shared).arg(&index_object)
            .arg("-L").arg(&runtime_dir).arg("-lhacklang_cranelift_runtime")
            .arg("-rpath").arg(&runtime_dir).output().expect("link array-index HIR object");
        assert!(index_link.status.success(), "array-index object link failed: {}",
            String::from_utf8_lossy(&index_link.stderr));
        let index_path = CString::new(index_shared.to_string_lossy().as_bytes()).unwrap();
        let index_handle = unsafe { dlopen(index_path.as_ptr(), 2) };
        assert!(!index_handle.is_null(), "dlopen failed for array-index object");
        let index_address = unsafe { dlsym(index_handle, hir_entry_name.as_ptr()) };
        assert!(!index_address.is_null(), "array-index hl_entry symbol missing");
        let index_entry: unsafe extern "C" fn(*mut HlCraneliftContext, *mut HlCraneliftValue) -> i32 =
            unsafe { std::mem::transmute(index_address) };
        let mut index_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 4096, &mut index_context), 0);
        let mut indexed_value = HlCraneliftValue::number(-1.0);
        assert_eq!(unsafe { index_entry(index_context, &mut indexed_value) }, 0);
        assert_eq!(indexed_value.tag, 2);
        assert_eq!(indexed_value.payload, 1);
        assert_eq!(hl_cranelift_context_destroy(index_context), 0);

        // A computed numeric index must execute through the same runtime ABI.
        let computed_index_expression = crate::hir::Expression {
            id: crate::hir::ExprId(35),
            kind: crate::hir::ExprKind::Index {
                target: Box::new(crate::hir::Expression {
                    id: crate::hir::ExprId(30),
                    kind: crate::hir::ExprKind::Array(vec![
                        crate::hir::Expression { id: crate::hir::ExprId(31), kind: crate::hir::ExprKind::Number(10.0) },
                        crate::hir::Expression { id: crate::hir::ExprId(32), kind: crate::hir::ExprKind::Number(20.0) },
                        crate::hir::Expression { id: crate::hir::ExprId(33), kind: crate::hir::ExprKind::Number(30.0) },
                    ]),
                }),
                index: Box::new(crate::hir::Expression {
                    id: crate::hir::ExprId(34),
                    kind: crate::hir::ExprKind::Binary {
                        op: crate::hir::BinaryOp::Sub,
                        left: Box::new(crate::hir::Expression { id: crate::hir::ExprId(36), kind: crate::hir::ExprKind::Number(2.0) }),
                        right: Box::new(crate::hir::Expression { id: crate::hir::ExprId(37), kind: crate::hir::ExprKind::Number(1.0) }),
                    },
                }),
            },
        };
        let computed_object = std::env::temp_dir().join(format!("{stem}-index-computed.o"));
        let computed_shared = std::env::temp_dir().join(format!("{stem}-index-computed.so"));
        crate::cranelift_aggregates::emit_array_index_object(&computed_index_expression, &computed_object)
            .expect("emit computed-index HIR object");
        let computed_link = Command::new("ld")
            .arg("-shared").arg("-o").arg(&computed_shared).arg(&computed_object)
            .arg("-L").arg(&runtime_dir).arg("-lhacklang_cranelift_runtime")
            .arg("-rpath").arg(&runtime_dir).output().expect("link computed-index HIR object");
        assert!(computed_link.status.success(), "computed-index object link failed: {}",
            String::from_utf8_lossy(&computed_link.stderr));
        let computed_path = CString::new(computed_shared.to_string_lossy().as_bytes()).unwrap();
        let computed_handle = unsafe { dlopen(computed_path.as_ptr(), 2) };
        assert!(!computed_handle.is_null(), "dlopen failed for computed-index object");
        let computed_address = unsafe { dlsym(computed_handle, hir_entry_name.as_ptr()) };
        assert!(!computed_address.is_null(), "computed-index hl_entry symbol missing");
        let computed_entry: unsafe extern "C" fn(*mut HlCraneliftContext, *mut HlCraneliftValue) -> i32 =
            unsafe { std::mem::transmute(computed_address) };
        let mut computed_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 4096, &mut computed_context), 0);
        let mut computed_value = HlCraneliftValue::number(-1.0);
        assert_eq!(unsafe { computed_entry(computed_context, &mut computed_value) }, 0);
        assert_eq!(computed_value.as_number(), Some(20.0));
        assert_eq!(hl_cranelift_context_destroy(computed_context), 0);

        // A runtime bounds error must propagate without modifying the output.
        let out_of_bounds_expression = crate::hir::Expression {
            id: crate::hir::ExprId(22),
            kind: crate::hir::ExprKind::Index {
                target: Box::new(crate::hir::Expression {
                    id: crate::hir::ExprId(20),
                    kind: crate::hir::ExprKind::Array(vec![
                        crate::hir::Expression { id: crate::hir::ExprId(18), kind: crate::hir::ExprKind::Number(3.0) },
                    ]),
                }),
                index: Box::new(crate::hir::Expression {
                    id: crate::hir::ExprId(21), kind: crate::hir::ExprKind::Number(1.0),
                }),
            },
        };
        let oob_object = std::env::temp_dir().join(format!("{stem}-index-oob.o"));
        let oob_shared = std::env::temp_dir().join(format!("{stem}-index-oob.so"));
        crate::cranelift_aggregates::emit_array_index_object(&out_of_bounds_expression, &oob_object)
            .expect("emit out-of-bounds HIR object");
        let oob_link = Command::new("ld")
            .arg("-shared").arg("-o").arg(&oob_shared).arg(&oob_object)
            .arg("-L").arg(&runtime_dir).arg("-lhacklang_cranelift_runtime")
            .arg("-rpath").arg(&runtime_dir).output().expect("link out-of-bounds object");
        assert!(oob_link.status.success(), "out-of-bounds object link failed: {}",
            String::from_utf8_lossy(&oob_link.stderr));
        let oob_path = CString::new(oob_shared.to_string_lossy().as_bytes()).unwrap();
        let oob_handle = unsafe { dlopen(oob_path.as_ptr(), 2) };
        assert!(!oob_handle.is_null(), "dlopen failed for out-of-bounds object");
        let oob_address = unsafe { dlsym(oob_handle, hir_entry_name.as_ptr()) };
        assert!(!oob_address.is_null(), "out-of-bounds hl_entry symbol missing");
        let oob_entry: unsafe extern "C" fn(*mut HlCraneliftContext, *mut HlCraneliftValue) -> i32 =
            unsafe { std::mem::transmute(oob_address) };
        let mut oob_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 4096, &mut oob_context), 0);
        let mut untouched = HlCraneliftValue::number(77.0);
        assert_eq!(unsafe { oob_entry(oob_context, &mut untouched) }, 11);
        assert_eq!(untouched.as_number(), Some(77.0));
        assert_eq!(hl_cranelift_context_destroy(oob_context), 0);

        // Execute HIR string-length lowering against the same standalone runtime.
        // The literal contains three Unicode scalar values but seven UTF-8 bytes.
        let string_expression = crate::hir::Expression {
            id: crate::hir::ExprId(7),
            kind: crate::hir::ExprKind::Length(Box::new(crate::hir::Expression {
                id: crate::hir::ExprId(6),
                kind: crate::hir::ExprKind::String("aé🙂".into()),
            })),
        };
        let string_object = std::env::temp_dir().join(format!("{stem}-string.o"));
        let string_shared = std::env::temp_dir().join(format!("{stem}-string.so"));
        crate::cranelift_aggregates::emit_string_length_object(&string_expression, &string_object)
            .expect("emit string-length HIR object");
        let string_link = Command::new("ld")
            .arg("-shared").arg("-o").arg(&string_shared).arg(&string_object)
            .arg("-L").arg(&runtime_dir).arg("-lhacklang_cranelift_runtime")
            .arg("-rpath").arg(&runtime_dir).output().expect("link string HIR object");
        assert!(string_link.status.success(), "string HIR object link failed: {}",
            String::from_utf8_lossy(&string_link.stderr));
        let string_path = CString::new(string_shared.to_string_lossy().as_bytes()).unwrap();
        let string_handle = unsafe { dlopen(string_path.as_ptr(), 2) };
        assert!(!string_handle.is_null(), "dlopen failed for string HIR object");
        let string_address = unsafe { dlsym(string_handle, hir_entry_name.as_ptr()) };
        assert!(!string_address.is_null(), "string HIR hl_entry symbol missing");
        let string_entry: unsafe extern "C" fn(*mut HlCraneliftContext, *mut usize) -> i32 =
            unsafe { std::mem::transmute(string_address) };
        let mut string_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(100, 4096, &mut string_context), 0);
        let mut string_length = usize::MAX;
        assert_eq!(unsafe { string_entry(string_context, &mut string_length) }, 0);
        assert_eq!(string_length, 3, "length counts Unicode scalar values, not UTF-8 bytes");
        assert_eq!(hl_cranelift_context_destroy(string_context), 0);

        // Runtime errors must pass through unchanged and preserve the output.
        let mut invalid_output = 123usize;
        assert_eq!(unsafe { hir_entry(core::ptr::null_mut(), &mut invalid_output) }, 1);
        assert_eq!(invalid_output, 123);

        assert_eq!(unsafe { dlclose(oob_handle) }, 0);
        assert_eq!(unsafe { dlclose(computed_handle) }, 0);
        assert_eq!(unsafe { dlclose(index_handle) }, 0);
        assert_eq!(unsafe { dlclose(string_handle) }, 0);
        assert_eq!(unsafe { dlclose(empty_handle) }, 0);
        assert_eq!(unsafe { dlclose(hir_handle) }, 0);
        for path in [&oob_object, &oob_shared, &computed_object, &computed_shared, &index_object, &index_shared, &string_object, &string_shared, &hir_object, &hir_shared, &empty_object, &empty_shared] {
            std::fs::remove_file(path).expect("remove generated HIR artifact");
        }
        assert_eq!(unsafe { dlclose(handle) }, 0);
        std::fs::remove_file(object).expect("remove generated object");
        std::fs::remove_file(shared).expect("remove linked object");
    }
    #[test]
    #[ignore = "requires the standalone Cranelift runtime; invoked explicitly by CI"]
    fn generated_function_executes_local_aggregates_and_propagates_runtime_errors() {
        use crate::{evaluador::{Evaluator, Value}, hir, lexer::Lexer, memory, parser::Parser};

        fn emit(source: &str, object: &Path) -> crate::hir::Program {
            let mut lexer = Lexer::new(source.to_string());
            let tokens = lexer.tokenize().expect("tokenize function source");
            let mut parser = Parser::new(tokens);
            let ast = parser.parse_program().expect("parse function source");
            let program = hir::lower(&ast).expect("lower function source");
            let plan = memory::plan(&program);
            crate::cranelift_functions::emit_function_object(&program, &plan, object)
                .expect("emit function object");
            program
        }

        fn interpret_number(source: &str, variable: &str) -> f64 {
            let mut lexer = Lexer::new(source.to_string());
            let tokens = lexer.tokenize().expect("tokenize differential source");
            let mut parser = Parser::new(tokens);
            let ast = parser.parse_program().expect("parse differential source");
            let mut evaluator = Evaluator::new();
            evaluator.evaluate(&ast).unwrap_or_else(|error| panic!("evaluate interpreter reference for {source:?}: {error}"));
            match evaluator.get_var(variable) {
                Some(Value::Number(value)) => *value,
                other => panic!("interpreter variable {variable} is not a number: {other:?}"),
            }
        }

        fn link_object(object: &Path, shared: &Path, runtime_dir: &Path) {
            let link = Command::new("ld")
                .arg("-shared").arg("-o").arg(shared).arg(object)
                .arg("-L").arg(runtime_dir).arg("-lhacklang_cranelift_runtime")
                .arg("-rpath").arg(runtime_dir)
                .output().expect("link generated function object");
            assert!(link.status.success(), "function object link failed: {}",
                String::from_utf8_lossy(&link.stderr));
        }

        fn run_generated_function(
            source: &str,
            function_index: usize,
            argument: f64,
            runtime_dir: &Path,
            stem: &str,
            suffix: &str,
        ) -> (f64, i32) {
            let object = std::env::temp_dir().join(format!("{stem}-{suffix}.o"));
            let shared = std::env::temp_dir().join(format!("{stem}-{suffix}.so"));
            let program = emit(source, &object);
            let function_id = program.functions[function_index].id.0;
            link_object(&object, &shared, runtime_dir);
            let path = CString::new(shared.to_string_lossy().as_bytes()).unwrap();
            let handle = unsafe { dlopen(path.as_ptr(), 2) };
            assert!(!handle.is_null(), "dlopen failed for {suffix} function object");
            let symbol = CString::new(format!("hl_fn_{function_id}")).unwrap();
            let address = unsafe { dlsym(handle, symbol.as_ptr()) };
            assert!(!address.is_null(), "function symbol missing for {suffix}");
            let function: extern "C" fn(*mut HlCraneliftContext, f64) -> f64 =
                unsafe { std::mem::transmute(address) };
            let mut context = core::ptr::null_mut();
            assert_eq!(hl_cranelift_context_create(1000, 16384, &mut context), 0);
            let result = function(context, argument);
            let mut message = [0u8; 128];
            let mut message_length = 0usize;
            let mut error_code = -1i32;
            assert_eq!(hl_cranelift_context_last_error(context, message.as_mut_ptr(), message.len(),
                &mut message_length, &mut error_code), 0);
            assert_eq!(hl_cranelift_context_destroy(context), 0);
            assert_eq!(unsafe { dlclose(handle) }, 0);
            std::fs::remove_file(&object).expect("remove generated aggregate-return object");
            std::fs::remove_file(&shared).expect("remove linked aggregate-return object");
            (result, error_code)
        }

        let runtime_dir = std::env::current_dir().expect("repository working directory")
            .join("target/cranelift-runtime/release");
        let stem = format!("hacklang-cranelift-function-arrays-{}", std::process::id());

        // The second binding exercises the runtime's deep-copy array helper.
        let source = "let inspect = |n| (let values = [10, 20, 30]; let copied = values; copied[2 - 1] = 99; return values[2 - 1] + copied[2 - 1] + len(values) + n;); let caller = |n| inspect(n) + 1; let expected = caller(1); let expected_again = caller(5);";
        let object = std::env::temp_dir().join(format!("{stem}.o"));
        let shared = std::env::temp_dir().join(format!("{stem}.so"));
        let program = emit(source, &object);
        assert_eq!(program.functions.len(), 2);
        let function_id = program.functions[1].id.0;
        link_object(&object, &shared, &runtime_dir);
        let path = CString::new(shared.to_string_lossy().as_bytes()).unwrap();
        let handle = unsafe { dlopen(path.as_ptr(), 2) };
        assert!(!handle.is_null(), "dlopen failed for local-array function object");
        let symbol = CString::new(format!("hl_fn_{function_id}")).unwrap();
        let address = unsafe { dlsym(handle, symbol.as_ptr()) };
        assert!(!address.is_null(), "local-array function symbol missing");
        let function: extern "C" fn(*mut HlCraneliftContext, f64) -> f64 =
            unsafe { std::mem::transmute(address) };
        let mut context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(1000, 16384, &mut context), 0);
        let expected = interpret_number(source, "expected");
        let expected_again = interpret_number(source, "expected_again");
        assert_eq!(function(context, 1.0), expected, "Cranelift array mutation must match the interpreter");
        assert_eq!(function(context, 5.0), expected_again, "repeated activations must match the interpreter");
        let mut message = [0u8; 128];
        let mut message_length = 0usize;
        let mut error_code = -1i32;
        assert_eq!(hl_cranelift_context_last_error(context, message.as_mut_ptr(), message.len(),
            &mut message_length, &mut error_code), 0);
        assert_eq!(error_code, 0, "successful local-array execution must not leave a runtime error");
        assert_eq!(hl_cranelift_context_destroy(context), 0);
        assert_eq!(unsafe { dlclose(handle) }, 0);
        std::fs::remove_file(&object).expect("remove function object");
        std::fs::remove_file(&shared).expect("remove linked function object");

        // Boolean arrays must lower to I8 conditions through the same ABI.
        let bool_source = "let check = |n| (let flags = [true, false]; if (flags[0]) (return n + 1;); return n;);";
        let bool_object = std::env::temp_dir().join(format!("{stem}-bool.o"));
        let bool_shared = std::env::temp_dir().join(format!("{stem}-bool.so"));
        let bool_program = emit(bool_source, &bool_object);
        let bool_id = bool_program.functions[0].id.0;
        link_object(&bool_object, &bool_shared, &runtime_dir);
        let bool_path = CString::new(bool_shared.to_string_lossy().as_bytes()).unwrap();
        let bool_handle = unsafe { dlopen(bool_path.as_ptr(), 2) };
        assert!(!bool_handle.is_null(), "dlopen failed for boolean-array function object");
        let bool_symbol = CString::new(format!("hl_fn_{bool_id}")).unwrap();
        let bool_address = unsafe { dlsym(bool_handle, bool_symbol.as_ptr()) };
        assert!(!bool_address.is_null(), "boolean-array function symbol missing");
        let bool_function: extern "C" fn(*mut HlCraneliftContext, f64) -> f64 =
            unsafe { std::mem::transmute(bool_address) };
        let mut bool_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(1000, 16384, &mut bool_context), 0);
        assert_eq!(bool_function(bool_context, 4.0), 5.0);
        assert_eq!(hl_cranelift_context_destroy(bool_context), 0);
        assert_eq!(unsafe { dlclose(bool_handle) }, 0);
        std::fs::remove_file(&bool_object).expect("remove boolean-array function object");
        std::fs::remove_file(&bool_shared).expect("remove linked boolean-array function object");

        // UTF-8 strings are immutable context-owned values; copies preserve the handle,
        // while indexing returns a new one-character string by Unicode scalar.
        let string_source = "let inspect = |n| (let text = \"aé🙂\"; let copy = text; return len(copy) + len(text[1]) + n;); let caller = |n| inspect(n) + 1; let expected = caller(1);";
        let string_object = std::env::temp_dir().join(format!("{stem}-string.o"));
        let string_shared = std::env::temp_dir().join(format!("{stem}-string.so"));
        let string_program = emit(string_source, &string_object);
        let string_id = string_program.functions[1].id.0;
        link_object(&string_object, &string_shared, &runtime_dir);
        let string_path = CString::new(string_shared.to_string_lossy().as_bytes()).unwrap();
        let string_handle = unsafe { dlopen(string_path.as_ptr(), 2) };
        assert!(!string_handle.is_null(), "dlopen failed for local-string function object");
        let string_symbol = CString::new(format!("hl_fn_{string_id}")).unwrap();
        let string_address = unsafe { dlsym(string_handle, string_symbol.as_ptr()) };
        assert!(!string_address.is_null(), "local-string function symbol missing");
        let string_function: extern "C" fn(*mut HlCraneliftContext, f64) -> f64 =
            unsafe { std::mem::transmute(string_address) };
        let mut string_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(1000, 16384, &mut string_context), 0);
        let string_expected = interpret_number(string_source, "expected");
        assert_eq!(string_function(string_context, 1.0), string_expected,
            "UTF-8 string operations must match interpreter Unicode-scalar semantics");
        let mut string_message = [0u8; 128];
        let mut string_message_length = 0usize;
        let mut string_error_code = -1i32;
        assert_eq!(hl_cranelift_context_last_error(string_context, string_message.as_mut_ptr(),
            string_message.len(), &mut string_message_length, &mut string_error_code), 0);
        assert_eq!(string_error_code, 0);
        assert_eq!(hl_cranelift_context_destroy(string_context), 0);
        assert_eq!(unsafe { dlclose(string_handle) }, 0);
        std::fs::remove_file(&string_object).expect("remove string function object");
        std::fs::remove_file(&string_shared).expect("remove linked string function object");

        // Ordered maps preserve duplicate keys and first-match lookup semantics.
        let map_source = "let inspect = |n| (let original = @(\"dup\": 10, \"dup\": 20); let copy = original; copy[\"dup\"] = 99; return original[\"dup\"] + copy[\"dup\"] + len(original) + n;); let caller = |n| inspect(n) + 1; let expected = caller(1); let expected_again = caller(5);";
        let map_object = std::env::temp_dir().join(format!("{stem}-map.o"));
        let map_shared = std::env::temp_dir().join(format!("{stem}-map.so"));
        let map_program = emit(map_source, &map_object);
        let map_id = map_program.functions[1].id.0;
        link_object(&map_object, &map_shared, &runtime_dir);
        let map_path = CString::new(map_shared.to_string_lossy().as_bytes()).unwrap();
        let map_handle = unsafe { dlopen(map_path.as_ptr(), 2) };
        assert!(!map_handle.is_null(), "dlopen failed for local-map function object");
        let map_symbol = CString::new(format!("hl_fn_{map_id}")).unwrap();
        let map_address = unsafe { dlsym(map_handle, map_symbol.as_ptr()) };
        assert!(!map_address.is_null(), "local-map function symbol missing");
        let map_function: extern "C" fn(*mut HlCraneliftContext, f64) -> f64 =
            unsafe { std::mem::transmute(map_address) };
        let mut map_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(1000, 16384, &mut map_context), 0);
        let map_expected = interpret_number(map_source, "expected");
        let map_expected_again = interpret_number(map_source, "expected_again");
        assert_eq!(map_function(map_context, 1.0), map_expected,
            "map copy and first-match mutation must match interpreter semantics");
        assert_eq!(map_function(map_context, 5.0), map_expected_again);
        let mut map_message = [0u8; 128];
        let mut map_message_length = 0usize;
        let mut map_error_code = -1i32;
        assert_eq!(hl_cranelift_context_last_error(map_context, map_message.as_mut_ptr(),
            map_message.len(), &mut map_message_length, &mut map_error_code), 0);
        assert_eq!(map_error_code, 0);
        assert_eq!(hl_cranelift_context_destroy(map_context), 0);
        assert_eq!(unsafe { dlclose(map_handle) }, 0);
        std::fs::remove_file(&map_object).expect("remove map function object");
        std::fs::remove_file(&map_shared).expect("remove linked map function object");

        // Bool-valued maps feed native control-flow conditions.
        let bool_map_source = "let check = |n| (let values = @(\"enabled\": true); if (values[\"enabled\"]) (return n + 1;); return n;); let expected = check(4);";
        let bool_map_object = std::env::temp_dir().join(format!("{stem}-map-bool.o"));
        let bool_map_shared = std::env::temp_dir().join(format!("{stem}-map-bool.so"));
        let bool_map_program = emit(bool_map_source, &bool_map_object);
        let bool_map_id = bool_map_program.functions[0].id.0;
        link_object(&bool_map_object, &bool_map_shared, &runtime_dir);
        let bool_map_path = CString::new(bool_map_shared.to_string_lossy().as_bytes()).unwrap();
        let bool_map_handle = unsafe { dlopen(bool_map_path.as_ptr(), 2) };
        assert!(!bool_map_handle.is_null(), "dlopen failed for bool-valued map object");
        let bool_map_symbol = CString::new(format!("hl_fn_{bool_map_id}")).unwrap();
        let bool_map_address = unsafe { dlsym(bool_map_handle, bool_map_symbol.as_ptr()) };
        assert!(!bool_map_address.is_null(), "bool-valued map function symbol missing");
        let bool_map_function: extern "C" fn(*mut HlCraneliftContext, f64) -> f64 =
            unsafe { std::mem::transmute(bool_map_address) };
        let mut bool_map_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(1000, 16384, &mut bool_map_context), 0);
        assert_eq!(bool_map_function(bool_map_context, 4.0), interpret_number(bool_map_source, "expected"));
        assert_eq!(hl_cranelift_context_destroy(bool_map_context), 0);
        assert_eq!(unsafe { dlclose(bool_map_handle) }, 0);
        std::fs::remove_file(&bool_map_object).expect("remove bool-valued map object");
        std::fs::remove_file(&bool_map_shared).expect("remove linked bool-valued map object");

        // String-valued maps return context-owned strings through map_get.
        let string_map_source = "let check = |n| (let values = @(\"text\": \"aé\"); return len(values[\"text\"]) + n;); let expected = check(1);";
        let string_map_object = std::env::temp_dir().join(format!("{stem}-map-string.o"));
        let string_map_shared = std::env::temp_dir().join(format!("{stem}-map-string.so"));
        let string_map_program = emit(string_map_source, &string_map_object);
        let string_map_id = string_map_program.functions[0].id.0;
        link_object(&string_map_object, &string_map_shared, &runtime_dir);
        let string_map_path = CString::new(string_map_shared.to_string_lossy().as_bytes()).unwrap();
        let string_map_handle = unsafe { dlopen(string_map_path.as_ptr(), 2) };
        assert!(!string_map_handle.is_null(), "dlopen failed for string-valued map object");
        let string_map_symbol = CString::new(format!("hl_fn_{string_map_id}")).unwrap();
        let string_map_address = unsafe { dlsym(string_map_handle, string_map_symbol.as_ptr()) };
        assert!(!string_map_address.is_null(), "string-valued map function symbol missing");
        let string_map_function: extern "C" fn(*mut HlCraneliftContext, f64) -> f64 =
            unsafe { std::mem::transmute(string_map_address) };
        let mut string_map_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(1000, 16384, &mut string_map_context), 0);
        assert_eq!(string_map_function(string_map_context, 1.0), interpret_number(string_map_source, "expected"),
            "map_get string values must match interpreter Unicode-scalar semantics");
        assert_eq!(hl_cranelift_context_destroy(string_map_context), 0);
        assert_eq!(unsafe { dlclose(string_map_handle) }, 0);
        std::fs::remove_file(&string_map_object).expect("remove string-valued map object");
        std::fs::remove_file(&string_map_shared).expect("remove linked string-valued map object");

        // A missing map key records its status through the same sticky context.
        let missing_map_source = "let inspect = |n| (let values = @(\"present\": 10); return values[\"missing\"];);";
        let missing_map_object = std::env::temp_dir().join(format!("{stem}-map-missing.o"));
        let missing_map_shared = std::env::temp_dir().join(format!("{stem}-map-missing.so"));
        let missing_map_program = emit(missing_map_source, &missing_map_object);
        let missing_map_id = missing_map_program.functions[0].id.0;
        link_object(&missing_map_object, &missing_map_shared, &runtime_dir);
        let missing_map_path = CString::new(missing_map_shared.to_string_lossy().as_bytes()).unwrap();
        let missing_map_handle = unsafe { dlopen(missing_map_path.as_ptr(), 2) };
        assert!(!missing_map_handle.is_null(), "dlopen failed for missing-map-key function object");
        let missing_map_symbol = CString::new(format!("hl_fn_{missing_map_id}")).unwrap();
        let missing_map_address = unsafe { dlsym(missing_map_handle, missing_map_symbol.as_ptr()) };
        assert!(!missing_map_address.is_null(), "missing-map-key function symbol missing");
        let missing_map_function: extern "C" fn(*mut HlCraneliftContext, f64) -> f64 =
            unsafe { std::mem::transmute(missing_map_address) };
        let mut missing_map_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(1000, 16384, &mut missing_map_context), 0);
        assert_eq!(missing_map_function(missing_map_context, 0.0), 0.0);
        let mut missing_message = [0u8; 128];
        let mut missing_length = 0usize;
        let mut missing_code = 0i32;
        assert_eq!(hl_cranelift_context_last_error(missing_map_context, missing_message.as_mut_ptr(),
            missing_message.len(), &mut missing_length, &mut missing_code), 0);
        assert_eq!(missing_code, 12, "missing map key status must survive the scalar function ABI");
        assert!(missing_length > 0);
        assert_eq!(hl_cranelift_context_destroy(missing_map_context), 0);
        assert_eq!(unsafe { dlclose(missing_map_handle) }, 0);
        std::fs::remove_file(&missing_map_object).expect("remove missing-map-key object");
        std::fs::remove_file(&missing_map_shared).expect("remove missing-map-key shared object");

        // Aggregate return values cross the internal ABI through a caller-owned out-slot.
        let array_return_source = "let make = |n| (let result = [10, 20]; return result;); let caller = |n| (return len(make(n)) + n;); let expected = caller(1);";
        let array_return_expected = 3.0;
        let (array_return_actual, array_return_error) = run_generated_function(
            array_return_source, 1, 1.0, &runtime_dir, &stem, "array-return"
        );
        assert_eq!(array_return_error, 0);
        assert_eq!(array_return_actual, array_return_expected,
            "array returns must use an out-slot and preserve the returned aggregate handle");

        let map_return_source = "let make = |n| (let result = @(\"x\": 10); return result;); let caller = |n| (return len(make(n)) + n;); let expected = caller(1);";
        let map_return_expected = 2.0;
        let (map_return_actual, map_return_error) = run_generated_function(
            map_return_source, 1, 1.0, &runtime_dir, &stem, "map-return"
        );
        assert_eq!(map_return_error, 0);
        assert_eq!(map_return_actual, map_return_expected,
            "map returns must use an out-slot and preserve the returned aggregate handle");

        let string_return_source = "let make = |n| (let result = \"aé\"; return result;); let caller = |n| len(make(n)) + n; let expected = caller(1);";
        let string_return_expected = 3.0;
        let (string_return_actual, string_return_error) = run_generated_function(
            string_return_source, 1, 1.0, &runtime_dir, &stem, "string-return"
        );
        assert_eq!(string_return_error, 0);
        assert_eq!(string_return_actual, string_return_expected,
            "string returns must preserve the immutable context-owned handle");


        // Aggregate parameters are passed as HlCraneliftValue pointers and
        // materialized in the callee's FunctionActivationPlan frame slots.
        let array_parameter_source = "let consume = |items| (return len(items) + items[1];); let caller = |n| (return consume([10, 20]);); let expected = consume([10, 20]) + 1;";
        let array_parameter_expected = 22.0;
        let (array_parameter_actual, array_parameter_error) = run_generated_function(
            array_parameter_source, 1, 1.0, &runtime_dir, &stem, "array-parameter"
        );
        assert_eq!(array_parameter_error, 0);
        assert_eq!(array_parameter_actual, array_parameter_expected,
            "array parameters must be copied into activation slots");

        let map_parameter_source = r#"let consume = |items| (return len(items) + items["x"];); let caller = |n| (return consume(@("x": 10));); let expected = consume(@("x": 10)) + 1;"#;
        let map_parameter_expected = 11.0;
        let (map_parameter_actual, map_parameter_error) = run_generated_function(
            map_parameter_source, 1, 1.0, &runtime_dir, &stem, "map-parameter"
        );
        assert_eq!(map_parameter_error, 0);
        assert_eq!(map_parameter_actual, map_parameter_expected,
            "map parameters must preserve the existing runtime value semantics");

        let string_parameter_source = r#"let consume = |text| (return len(text) + len(text[1]);); let caller = |n| (return consume("aé🙂");); let expected = consume("aé🙂") + 1;"#;
        let string_parameter_expected = 4.0;
        let (string_parameter_actual, string_parameter_error) = run_generated_function(
            string_parameter_source, 1, 1.0, &runtime_dir, &stem, "string-parameter"
        );
        assert_eq!(string_parameter_error, 0);
        assert_eq!(string_parameter_actual, string_parameter_expected,
            "string parameters must preserve immutable UTF-8 handles");


        let array_parameter_copy_source = "let mutate = |items| (items[0] = 99; return items[0];); let caller = |n| (let original = [10, 20]; let changed = mutate(original); return original[0] + changed;);";
        let (array_parameter_copy_actual, array_parameter_copy_error) = run_generated_function(
            array_parameter_copy_source, 1, 1.0, &runtime_dir, &stem, "array-parameter-copy"
        );
        assert_eq!(array_parameter_copy_error, 0);
        assert_eq!(array_parameter_copy_actual, 109.0,
            "mutating an array parameter must not mutate the caller's value");

        let map_parameter_copy_source = r#"let mutate = |items| (items["x"] = 99; return items["x"];); let caller = |n| (let original = @("x": 10); let changed = mutate(original); return original["x"] + changed;);"#;
        let (map_parameter_copy_actual, map_parameter_copy_error) = run_generated_function(
            map_parameter_copy_source, 1, 1.0, &runtime_dir, &stem, "map-parameter-copy"
        );
        assert_eq!(map_parameter_copy_error, 0);
        assert_eq!(map_parameter_copy_actual, 109.0,
            "mutating a map parameter must not mutate the caller's value");

        // Aggregate values can cross multiple direct calls and return through
        // another function without losing their inferred type or copy semantics.
        let array_forward_source = "let make = |n| [10, 20]; let forward = |items| items; let consume = |items| (return len(items) + items[1];); let caller = |n| (return consume(forward(make(n))) + n;);";
        let (array_forward_actual, array_forward_error) = run_generated_function(
            array_forward_source, 3, 1.0, &runtime_dir, &stem, "array-parameter-forward"
        );
        assert_eq!(array_forward_error, 0);
        assert_eq!(array_forward_actual, 23.0,
            "array types must propagate through parameter forwarding and aggregate returns");

        let map_forward_source = r#"let make = |n| @("x": 10); let forward = |items| items; let consume = |items| (return len(items) + items["x"];); let caller = |n| (return consume(forward(make(n))) + n;);"#;
        let (map_forward_actual, map_forward_error) = run_generated_function(
            map_forward_source, 3, 1.0, &runtime_dir, &stem, "map-parameter-forward"
        );
        assert_eq!(map_forward_error, 0);
        assert_eq!(map_forward_actual, 12.0,
            "map types must propagate through parameter forwarding and aggregate returns");

        let string_forward_source = r#"let make = |n| "aé🙂"; let forward = |text| text; let consume = |text| (return len(text) + len(text[1]);); let caller = |n| (return consume(forward(make(n))) + n;);"#;
        let (string_forward_actual, string_forward_error) = run_generated_function(
            string_forward_source, 3, 1.0, &runtime_dir, &stem, "string-parameter-forward"
        );
        assert_eq!(string_forward_error, 0);
        assert_eq!(string_forward_actual, 5.0,
            "string types must propagate through parameter forwarding and aggregate returns");

        // A runtime index failure is recorded in the same context and remains
        // observable even though the current function ABI returns a scalar.
        let failing_source = "let inspect = |n| (let values = [10, 20]; return values[n];);";
        let failing_object = std::env::temp_dir().join(format!("{stem}-oob.o"));
        let failing_shared = std::env::temp_dir().join(format!("{stem}-oob.so"));
        let failing_program = emit(failing_source, &failing_object);
        let failing_id = failing_program.functions[0].id.0;
        link_object(&failing_object, &failing_shared, &runtime_dir);
        let failing_path = CString::new(failing_shared.to_string_lossy().as_bytes()).unwrap();
        let failing_handle = unsafe { dlopen(failing_path.as_ptr(), 2) };
        assert!(!failing_handle.is_null(), "dlopen failed for bounds-error function object");
        let failing_symbol = CString::new(format!("hl_fn_{failing_id}")).unwrap();
        let failing_address = unsafe { dlsym(failing_handle, failing_symbol.as_ptr()) };
        assert!(!failing_address.is_null(), "bounds-error function symbol missing");
        let failing_function: extern "C" fn(*mut HlCraneliftContext, f64) -> f64 =
            unsafe { std::mem::transmute(failing_address) };
        let mut failing_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(1000, 16384, &mut failing_context), 0);
        assert_eq!(failing_function(failing_context, 9.0), 0.0);
        let mut failing_message = [0u8; 128];
        let mut failing_length = 0usize;
        let mut failing_code = 0i32;
        assert_eq!(hl_cranelift_context_last_error(failing_context, failing_message.as_mut_ptr(),
            failing_message.len(), &mut failing_length, &mut failing_code), 0);
        assert_eq!(failing_code, 11, "out-of-bounds status must survive the scalar function ABI");
        assert!(failing_length > 0);
        assert_eq!(hl_cranelift_context_destroy(failing_context), 0);
        assert_eq!(unsafe { dlclose(failing_handle) }, 0);
        std::fs::remove_file(&failing_object).expect("remove failing function object");
        std::fs::remove_file(&failing_shared).expect("remove linked failing function object");

        // Execute module-scope aggregates through the same runtime used by
        // function activations. This checks deep-copy behavior, arrays, maps,
        // UTF-8 strings, indexed writes, and parity with the interpreter.
        use crate::hir::{ExprId, ExprKind, Expression, StmtId, StmtKind, Statement};
        let module_source = r#"let values = [10, 20]; let copy = values; copy[1] = 42; let table = @("x": 5); table["x"] = copy[1]; let text = "aé🙂"; let result = len(values) + values[1] + table["x"] + len(text);"#;
        let mut module_lexer = Lexer::new(module_source.to_string());
        let module_tokens = module_lexer.tokenize().expect("tokenize module aggregate source");
        let mut module_parser = Parser::new(module_tokens);
        let module_ast = module_parser.parse_program().expect("parse module aggregate source");
        let mut module_program = hir::lower(&module_ast).expect("lower module aggregate source");
        let result_binding = module_program.bindings.iter()
            .find(|binding| binding.name == "result")
            .expect("module result binding").id;
        module_program.statements.push(Statement {
            id: StmtId(90_001),
            kind: StmtKind::Return(Expression {
                id: ExprId(90_001),
                kind: ExprKind::Read(result_binding),
            }),
        });
        let module_object = std::env::temp_dir().join(format!("{stem}-module-aggregates.o"));
        let module_shared = std::env::temp_dir().join(format!("{stem}-module-aggregates.so"));
        let module_plan = memory::plan(&module_program);
        crate::cranelift_functions::emit_function_object(&module_program, &module_plan, &module_object)
            .expect("emit module aggregate entrypoint");
        link_object(&module_object, &module_shared, &runtime_dir);
        let module_path = CString::new(module_shared.to_string_lossy().as_bytes()).unwrap();
        let module_handle = unsafe { dlopen(module_path.as_ptr(), 2) };
        assert!(!module_handle.is_null(), "dlopen failed for module aggregate object");
        let module_symbol = CString::new("hl_entry").unwrap();
        let module_address = unsafe { dlsym(module_handle, module_symbol.as_ptr()) };
        assert!(!module_address.is_null(), "module aggregate entrypoint missing");
        let module_entry: extern "C" fn(*mut HlCraneliftContext) -> f64 =
            unsafe { std::mem::transmute(module_address) };
        let mut module_context = core::ptr::null_mut();
        assert_eq!(hl_cranelift_context_create(1000, 16384, &mut module_context), 0);
        let module_actual = module_entry(module_context);
        let mut module_message = [0u8; 128];
        let mut module_message_length = 0usize;
        let mut module_error = -1i32;
        assert_eq!(hl_cranelift_context_last_error(module_context, module_message.as_mut_ptr(),
            module_message.len(), &mut module_message_length, &mut module_error), 0);
        assert_eq!(module_error, 0, "module aggregate execution must not leave a runtime error");
        let mut module_evaluator = Evaluator::new();
        module_evaluator.evaluate(&module_ast).expect("evaluate module aggregate source");
        let module_expected = match module_evaluator.get_var("result") {
            Some(Value::Number(value)) => *value,
            other => panic!("module aggregate result is not numeric: {other:?}"),
        };
        assert_eq!(module_actual, module_expected, "module aggregate Cranelift result must match interpreter");
        assert_eq!(module_actual, 67.0);
        assert_eq!(hl_cranelift_context_destroy(module_context), 0);
        assert_eq!(unsafe { dlclose(module_handle) }, 0);
        std::fs::remove_file(&module_object).expect("remove module aggregate object");
        std::fs::remove_file(&module_shared).expect("remove linked module aggregate object");
    }

}
