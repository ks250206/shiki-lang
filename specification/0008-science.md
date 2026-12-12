# 0008 — Numerical types, data and kernel validation

The checker tracks SI dimensions with seven checked signed exponents. Addition and subtraction require matching dimensions. Multiplication adds exponents, division subtracts them. Quantities carry an F64 magnitude and their canonical dimension through execution. No prefix conversion or affine temperature conversion is implied.

Tensors are immutable row-major buffers with explicit F32 or F64 precision and one to eight positive static dimensions. The maximum element count is 2^20, including matmul outputs. Literal counts and products are checked statically. Dynamic arrays are length checked at construction. F32 rounds at input and each tensor operation. CPU operations use F64 intermediates, including sums and matmul. Numeric CSV accepts finite unquoted values and exact rank-two shapes. Errors return Result.

On x86-64 the elementwise CPU implementation uses baseline SSE2 with a scalar tail. Other targets use the scalar path. The optional native GPU feature runs host control flow in the interpreter and dispatches F32 add, subtract and multiply via wgpu. The WGSL module accepts storage arrays and checks the final workgroup boundary. Buffer allocation, submission and readback use the device API. Matmul and unsupported tensor arithmetic on the GPU target fail explicitly.

`shiki science` records the backend, device, seed, precision, element count, operations, maximum absolute error and tolerance against scalar F32. A fixed 64-bit linear congruential generator populates 1027-element inputs, covering SIMD and workgroup tails. CI runs software Vulkan and rejects differences above 1e-6. This is a correctness check. It makes no throughput claim.
