(module
  (memory (export "memory") 2)
  ;; One fresh instance per call. New text begins beyond the return area.
  (global $next (mut i32) (i32.const 256))
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    global.get $next
    global.get $next local.get 3 i32.add global.set $next)
  ;; (string, s64) -> record { text: string, count: s64 }
  (func (export "make-label") (param i32 i32 i64) (result i32)
    i32.const 8 local.get 0 i32.store
    i32.const 12 local.get 1 i32.store
    i32.const 16 local.get 2 i64.store
    i32.const 8)
  ;; The two words at offset 8 hold the pointer and length of the string.
  (func (export "caption") (param i32 i32 i64) (result i32)
    i32.const 8 local.get 0 i32.store
    i32.const 12 local.get 1 i32.store
    i32.const 8))
