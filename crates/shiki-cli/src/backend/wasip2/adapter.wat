;; ADR 0335. This implements the synchronous calls made by wasmgc.shiki,
;; not a general-purpose libc. All pointers refer to exported memory zero.
(module
  (import "env" "memory" (memory 1))
  (import "__main_module__" "_start" (func $start))
  ;; Begin command
  (import "wasi:cli/exit@0.2.0" "exit" (func $exit (param i32)))
  (import "wasi:cli/exit@0.2.0" "exit-with-code" (func $exit-code-host (param i32)))
  (import "wasi:cli/environment@0.2.0" "get-arguments" (func $args (param i32)))
  (import "wasi:cli/environment@0.2.0" "get-environment" (func $env (param i32)))
  (import "wasi:cli/stdin@0.2.0" "get-stdin" (func $stdin (result i32)))
  ;; End command
  (import "wasi:cli/stdout@0.2.0" "get-stdout" (func $stdout (result i32)))
  (import "wasi:cli/stderr@0.2.0" "get-stderr" (func $stderr (result i32)))
  (import "wasi:io/streams@0.2.0" "[method]input-stream.blocking-read" (func $read (param i32 i64 i32)))
  (import "wasi:io/streams@0.2.0" "[method]output-stream.blocking-write-and-flush" (func $write (param i32 i32 i32 i32)))
  (import "wasi:io/streams@0.2.0" "[resource-drop]input-stream" (func $drop-in (param i32)))
  (import "wasi:io/streams@0.2.0" "[resource-drop]output-stream" (func $drop-out (param i32)))
  (import "wasi:io/error@0.2.0" "[resource-drop]error" (func $drop-error (param i32)))
  (import "wasi:clocks/wall-clock@0.2.0" "now" (func $wall (param i32)))
  (import "wasi:clocks/monotonic-clock@0.2.0" "now" (func $monotonic (result i64)))
  (import "wasi:random/random@0.2.0" "get-random-bytes" (func $random (param i64 i32)))
  ;; Begin command
  (import "wasi:filesystem/preopens@0.2.0" "get-directories" (func $preopens (param i32)))
  (import "wasi:filesystem/types@0.2.0" "[method]descriptor.open-at" (func $open (param i32 i32 i32 i32 i32 i32 i32)))
  (import "wasi:filesystem/types@0.2.0" "[method]descriptor.read" (func $file-read (param i32 i64 i64 i32)))
  (import "wasi:filesystem/types@0.2.0" "[method]descriptor.write" (func $file-write (param i32 i32 i32 i64 i32)))
  (import "wasi:filesystem/types@0.2.0" "[method]descriptor.stat-at" (func $stat (param i32 i32 i32 i32 i32)))
  (import "wasi:filesystem/types@0.2.0" "[method]descriptor.create-directory-at" (func $mkdir (param i32 i32 i32 i32)))
  (import "wasi:filesystem/types@0.2.0" "[method]descriptor.rename-at" (func $rename (param i32 i32 i32 i32 i32 i32 i32)))
  (import "wasi:filesystem/types@0.2.0" "[method]descriptor.remove-directory-at" (func $rmdir (param i32 i32 i32 i32)))
  (import "wasi:filesystem/types@0.2.0" "[method]descriptor.unlink-file-at" (func $unlink (param i32 i32 i32 i32)))
  (import "wasi:filesystem/types@0.2.0" "[method]descriptor.read-directory" (func $list (param i32 i32)))
  (import "wasi:filesystem/types@0.2.0" "[method]directory-entry-stream.read-directory-entry" (func $next (param i32 i32)))
  (import "wasi:filesystem/types@0.2.0" "[resource-drop]directory-entry-stream" (func $drop-list (param i32)))
  (import "wasi:filesystem/types@0.2.0" "[resource-drop]descriptor" (func $close (param i32)))
  ;; End command

  ;; Network imports

  ;; Begin command
  (export "wasi:cli/run@0.2.0#run" (func $run))
  (func $run (result i32)
    call $start i32.const 0)
  (func $exit-status (param i32)
    local.get 0 i32.const 0 i32.ne call $exit unreachable)
  (func $exit-code (param i32)
    local.get 0 i32.const 1 local.get 0 i32.const 255 i32.le_u select call $exit-code-host unreachable)
  ;; build.rs selects the exit API for published and temporary commands.
  (export "proc_exit" (func $exit-status))
  ;; End command

  ;; Canonical return storage is live for one synchronous import. Start
  ;; above the highest guest page, even if a prior import grew the memory.
  ;; Use i64 until the end address is known to fit in wasm32.
  (global $cursor (mut i64) (i64.const 0))
  (func $alloc (export "cabi_realloc") (param $old i32) (param $size i32)
      (param $align i32) (param $len i32) (result i32)
    (local $ptr i64) (local $mask i64) (local $pages i32)
    local.get $align i64.extend_i32_u i64.const 1 i64.sub local.set $mask
    global.get $cursor local.get $mask i64.add
    i64.const -1 local.get $mask i64.xor i64.and local.tee $ptr
    local.get $len i64.extend_i32_u i64.add global.set $cursor
    global.get $cursor i64.const 0xffffffff i64.gt_u if unreachable end
    global.get $cursor i64.const 65535 i64.add i64.const 16 i64.shr_u i32.wrap_i64
    local.tee $pages memory.size i32.gt_u if
      local.get $pages memory.size i32.sub memory.grow i32.const -1 i32.eq if unreachable end
    end
    local.get $size if
      local.get $ptr i32.wrap_i64 local.get $old
      local.get $size local.get $len local.get $size local.get $len i32.lt_u select
      memory.copy
    end
    local.get $ptr i32.wrap_i64)
  (func $begin (result i32)
    i32.const 120 i64.load32_u i64.const 1 i64.add i64.const 16 i64.shl global.set $cursor
    ;; The largest result is result<descriptor-stat, error-code> (104 bytes).
    i32.const 0 i32.const 0 i32.const 8 i32.const 104 call $alloc)

  ;; Begin command
  ;; Materialize argv or key=value. The sizes and copy calls walk exactly
  ;; the same elements, including argv[0] which the Shiki runtime removes.
  (func $strings (param $environment i32) (param $sizes i32)
      (param $array i32) (param $buffer i32) (result i32)
    (local $ret i32) (local $ptr i32) (local $n i32) (local $dst i32)
    (local $value i32) (local $len i32)
    call $begin local.set $ret
    local.get $environment if local.get $ret call $env else local.get $ret call $args end
    local.get $ret i32.load local.set $ptr
    local.get $ret i32.load offset=4 local.set $n
    local.get $sizes if local.get $array local.get $n i32.store
    else local.get $buffer local.set $dst end
    block $done loop $each
      local.get $n i32.eqz br_if $done
      local.get $sizes i32.eqz if
        local.get $array local.get $dst i32.store
        local.get $array i32.const 4 i32.add local.set $array
      end
      local.get $environment local.set $value
      loop $part
        local.get $ptr i32.load offset=4 local.set $len
        local.get $sizes i32.eqz if
          local.get $dst local.get $ptr i32.load local.get $len memory.copy
          local.get $dst local.get $len i32.add
          i32.const 61 i32.const 0 local.get $value select i32.store8
        end
        local.get $dst local.get $len i32.add i32.const 1 i32.add local.set $dst
        local.get $ptr i32.const 8 i32.add local.set $ptr
        local.get $value if i32.const 0 local.set $value br $part end
      end
      local.get $n i32.const 1 i32.sub local.set $n br $each
    end end
    local.get $sizes if local.get $buffer local.get $dst i32.store end
    i32.const 0)
  (func (export "args_sizes_get") (param i32 i32) (result i32)
    i32.const 0 i32.const 1 local.get 0 local.get 1 call $strings)
  (func (export "args_get") (param i32 i32) (result i32)
    i32.const 0 i32.const 0 local.get 0 local.get 1 call $strings)
  (export "environ_sizes_get" (func $environ_sizes_get))
  (func $environ_sizes_get (param i32 i32) (result i32)
    i32.const 1 i32.const 1 local.get 0 local.get 1 call $strings)
  (export "environ_get" (func $environ_get))
  (func $environ_get (param i32 i32) (result i32)
    i32.const 1 i32.const 0 local.get 0 local.get 1 call $strings)
  ;; End command

  (func $nanos (param $p i32) (result i64)
    local.get $p i64.load i64.const 1000000000 i64.mul
    local.get $p i64.load32_u offset=8 i64.add)
  (func (export "clock_time_get") (param $id i32) (param i64) (param $out i32) (result i32)
    (local $ret i32)
    local.get $out local.get $id if (result i64)
      call $monotonic
    else
      call $begin local.tee $ret call $wall local.get $ret call $nanos
    end i64.store i32.const 0)
  (func (export "random_get") (param $p i32) (param $len i32) (result i32)
    (local $ret i32)
    local.get $len i64.extend_i32_u call $begin local.tee $ret call $random
    local.get $ret i32.load offset=4 local.get $len i32.ne if i32.const 29 return end
    local.get $p local.get $ret i32.load local.get $len memory.copy i32.const 0)

  ;; Begin command
  ;; wasmgc.shiki opens one file at a time and retries short transfers
  ;; using a single iovec. fd 6 follows the three possible policy roots.
  (global $file (mut i32) (i32.const -1))
  (global $offset (mut i64) (i64.const 0))
  (func $advance (param $n i32)
    global.get $offset local.get $n i64.extend_i32_u i64.add global.set $offset)
  ;; End command
  (func $stream-error (param $ret i32) (result i32)
    local.get $ret i32.load8_u offset=4 i32.eqz if
      local.get $ret i32.load offset=8 call $drop-error i32.const 29 return
    end
    ;; closed input is EOF
    i32.const 0)
  ;; Begin command
  (func (export "fd_read") (param $fd i32) (param $vec i32) (param i32) (param $out i32) (result i32)
    (local $ret i32) (local $stream i32) (local $len i32)
    call $begin local.set $ret
    local.get $vec i32.load offset=4 local.set $len
    local.get $fd i32.eqz if
      call $stdin local.tee $stream local.get $len i64.extend_i32_u local.get $ret call $read
      local.get $stream call $drop-in
      local.get $ret i32.load8_u if
        local.get $out i32.const 0 i32.store local.get $ret call $stream-error return
      end
    else
      global.get $file local.get $len i64.extend_i32_u global.get $offset local.get $ret call $file-read
      local.get $ret i32.load8_u if i32.const 29 return end
      local.get $ret i32.load offset=8 call $advance
    end
    local.get $vec i32.load local.get $ret i32.load offset=4
    local.get $ret i32.load offset=8 local.tee $len memory.copy
    local.get $out local.get $len i32.store i32.const 0)
  (export "fd_write" (func $fd_write))
  (func $fd_write (param $fd i32) (param $vec i32) (param i32) (param $out i32) (result i32)
    (local $ret i32) (local $len i32)
    local.get $fd i32.const 6 i32.ne if
      local.get $fd local.get $vec i32.const 1 local.get $out call $stdio-write return
    end
    call $begin local.set $ret
    local.get $vec i32.load offset=4 local.set $len
    global.get $file local.get $vec i32.load local.get $len global.get $offset local.get $ret call $file-write
    local.get $ret i32.load8_u if i32.const 29 return end
    local.get $ret i64.load offset=8 i32.wrap_i64 local.tee $len call $advance
    local.get $out local.get $len i32.store i32.const 0)
  ;; End command
  (func $stdio-write (param $fd i32) (param $vec i32) (param i32) (param $out i32) (result i32)
    (local $ret i32) (local $stream i32) (local $len i32)
    call $begin local.set $ret
    local.get $vec i32.load offset=4 local.set $len
    local.get $fd i32.const 1 i32.eq if (result i32) call $stdout else call $stderr end
    local.tee $stream local.get $vec i32.load
    ;; blocking-write-and-flush accepts at most 4096 bytes.
    local.get $len i32.const 4096 local.get $len i32.const 4096 i32.lt_u select
    local.tee $len local.get $ret call $write
    local.get $stream call $drop-out
    local.get $ret i32.load8_u if
      local.get $ret call $stream-error drop i32.const 29 return
    end
    local.get $out local.get $len i32.store i32.const 0)

  ;; Begin command
  ;; Preopens are returned as owned (descriptor, string) pairs. Keep the
  ;; selected one only for the duration of the path operation.
  (func $root (param $fd i32) (result i32)
    (local $ret i32) (local $p i32) (local $count i32) (local $selected i32)
    call $begin local.tee $ret call $preopens
    local.get $ret i32.load local.set $p
    local.get $ret i32.load offset=4 local.set $count
    i32.const -1 local.set $selected
    block $done loop $each
      local.get $count i32.eqz br_if $done
      local.get $fd i32.const 3 i32.eq if
        local.get $p i32.load local.set $selected
      else
        local.get $p i32.load call $close
      end
      local.get $p i32.const 12 i32.add local.set $p
      local.get $fd i32.const 1 i32.sub local.set $fd
      local.get $count i32.const 1 i32.sub local.set $count br $each
    end end
    local.get $selected)
  (func (export "path_open") (param $fd i32) (param $lookup i32) (param $p i32) (param $len i32)
      (param $flags i32) (param $rights i64) (param i64 i32) (param $out i32) (result i32)
    (local $ret i32) (local $dir i32)
    local.get $fd call $root local.tee $dir i32.const -1 i32.eq if i32.const 8 return end
    local.get $dir local.get $lookup local.get $p local.get $len local.get $flags
    ;; Exclusive creation (5) needs write. Files and directory listings need read.
    i32.const 2 i32.const 1 local.get $rights i64.const 64 i64.eq select
    call $begin local.tee $ret call $open
    local.get $dir call $close
    local.get $ret i32.load8_u if i32.const 29 return end
    local.get $ret i32.load offset=4 global.set $file
    i64.const 0 global.set $offset
    local.get $out i32.const 6 i32.store i32.const 0)
  (func (export "fd_close") (param i32) (result i32)
    global.get $file call $close i32.const -1 global.set $file i32.const 0)

  ;; Only directory, symlink and regular file have distinct Shiki names.
  (func $type (param $kind i32) (result i32)
    local.get $kind i32.const 3 i32.eq if i32.const 3 return end
    local.get $kind i32.const 5 i32.eq if i32.const 7 return end
    i32.const 4 i32.const 0 local.get $kind i32.const 6 i32.eq select)
  (func (export "path_filestat_get") (param $fd i32) (param $lookup i32)
      (param $p i32) (param $len i32) (param $out i32) (result i32)
    (local $ret i32) (local $dir i32)
    local.get $fd call $root local.tee $dir i32.const -1 i32.eq if i32.const 8 return end
    local.get $dir local.get $lookup local.get $p local.get $len call $begin local.tee $ret call $stat
    local.get $dir call $close
    local.get $ret i32.load8_u if
      ;; Fs.exists distinguishes no-entry from other failures.
      i32.const 44 i32.const 29 local.get $ret i32.load8_u offset=8 i32.const 20 i32.eq select return
    end
    local.get $out local.get $ret i32.load8_u offset=8 call $type i32.store8 offset=16
    local.get $out local.get $ret i64.load offset=24 i64.store offset=32
    local.get $out local.get $ret i32.load8_u offset=56 if (result i64)
      local.get $ret i32.const 64 i32.add call $nanos
    else i64.const 0 end i64.store offset=48 i32.const 0)

  (func (export "path_rename") (param $fd i32) (param $p i32) (param $len i32)
      (param $other i32) (param $q i32) (param $n i32) (result i32)
    (local $ret i32) (local $dir i32)
    local.get $fd local.get $other i32.ne if i32.const 76 return end
    local.get $fd call $root local.tee $dir i32.const -1 i32.eq if i32.const 8 return end
    local.get $dir local.get $p local.get $len local.get $dir local.get $q local.get $n
    call $begin local.tee $ret call $rename
    local.get $dir call $close local.get $ret i32.load8_u)
  (func (export "path_create_directory") (param i32 i32 i32) (result i32)
    (local $ret i32) (local $dir i32)
    local.get 0 call $root local.tee $dir i32.const -1 i32.eq if i32.const 8 return end
    local.get $dir local.get 1 local.get 2 call $begin local.tee $ret call $mkdir
    local.get $dir call $close local.get $ret i32.load8_u)
  (func (export "path_remove_directory") (param i32 i32 i32) (result i32)
    (local $ret i32) (local $dir i32)
    local.get 0 call $root local.tee $dir i32.const -1 i32.eq if i32.const 8 return end
    local.get $dir local.get 1 local.get 2 call $begin local.tee $ret call $rmdir
    local.get $dir call $close local.get $ret i32.load8_u)
  (func (export "path_unlink_file") (param i32 i32 i32) (result i32)
    (local $ret i32) (local $dir i32)
    local.get 0 call $root local.tee $dir i32.const -1 i32.eq if i32.const 8 return end
    local.get $dir local.get 1 local.get 2 call $begin local.tee $ret call $unlink
    local.get $dir call $close local.get $ret i32.load8_u)

  ;; Fs.list asks for one bounded page of dirents with cookie zero. It
  ;; rejects a full buffer and sorts the names after filtering . and ..
  (func (export "fd_readdir") (param i32) (param $p i32) (param $capacity i32)
      (param i64) (param $used i32) (result i32)
    (local $ret i32) (local $stream i32) (local $n i32) (local $len i32) (local $error i32)
    global.get $file call $begin local.tee $ret call $list
    local.get $ret i32.load8_u if i32.const 29 return end
    local.get $ret i32.load offset=4 local.set $stream
    block $done loop $each
      local.get $stream call $begin local.tee $ret call $next
      local.get $ret i32.load8_u if i32.const 29 local.set $error br $done end
      local.get $ret i32.load8_u offset=4 i32.eqz br_if $done
      local.get $ret i32.load offset=16 local.set $len
      local.get $n i32.const 24 i32.add local.get $len i32.add local.tee $n
      local.get $capacity i32.ge_u if local.get $capacity local.set $n br $done end
      local.get $p local.get $len i32.store offset=16
      local.get $p local.get $ret i32.load8_u offset=8 call $type i32.store8 offset=20
      local.get $p i32.const 24 i32.add local.tee $p
      local.get $ret i32.load offset=12 local.get $len memory.copy
      local.get $p local.get $len i32.add local.set $p br $each
    end end
    local.get $stream call $drop-list
    local.get $used local.get $n i32.store local.get $error)
  ;; End command
)
