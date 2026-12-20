  ;; ADR 0337. Each operation starts a fresh arena with $begin. Its first
  ;; 104 bytes are canonical result storage. Never call $begin again until
  ;; all returned data has been copied out by the GC guest.
  (func $space (param i32) (result i32)
    i32.const 0 i32.const 0 i32.const 8 local.get 0 call $alloc)
  (func $wait (param i32)
    local.get 0 call $block local.get 0 call $drop-poll)

  ;; Return true on EOF. Compact the byte lists as they arrive. No other
  ;; data allocated by these reads remains live.
  (func $read-all (param $stream i32) (param $dst i32) (param $r i32) (result i32)
    (local $p i32) (local $n i32)
    global.get $cursor i32.wrap_i64 local.set $p
    local.get $dst local.get $p i32.store
    loop $more
      local.get $stream i64.const 32768 local.get $r call $read
      local.get $r i32.load8_u if
        local.get $dst local.get $n i32.store offset=4
        local.get $r call $stream-error i32.eqz return
      end
      local.get $p local.get $n i32.add
      local.get $r i32.load offset=4 local.get $r i32.load offset=8 memory.copy
      local.get $n local.get $r i32.load offset=8 i32.add local.tee $n
      i32.const 16777216 i32.le_u br_if $more
    end
    i32.const 0)

  (func $write-all (param $stream i32) (param $src i32) (param $r i32) (result i32)
    (local $p i32) (local $len i32) (local $chunk i32)
    local.get $src i32.load local.set $p
    local.get $src i32.load offset=4 local.set $len
    block $done loop $more
      local.get $len i32.eqz br_if $done
      local.get $stream local.get $p
      local.get $len i32.const 4096 local.get $len i32.const 4096 i32.lt_u select
      local.tee $chunk local.get $r call $write
      local.get $r i32.load8_u if
        local.get $r call $stream-error drop i32.const 0 return
      end
      local.get $p local.get $chunk i32.add local.set $p
      local.get $len local.get $chunk i32.sub local.set $len br $more
    end end i32.const 1)

  ;; Policy records are constructed from parsed grants. The returned
  ;; address is a pointer into this operation's arena, never a host handle.
  (func $equal (param $a i32) (param $b i32) (param $n i32) (result i32)
    block $done loop $compare
      local.get $n i32.eqz br_if $done
      local.get $n i32.const 1 i32.sub local.set $n
      local.get $a local.get $n i32.add i32.load8_u
      local.get $b local.get $n i32.add i32.load8_u i32.ne if i32.const 0 return end
      br $compare
    end end i32.const 1)
  (func $lookup (param $kind i32) (param $name i32) (param $owner i32) (result i32)
    (local $p i32)
    call $policy local.set $p
    block $done loop $scan
      local.get $p i32.load i32.eqz br_if $done
      local.get $p i32.load local.get $kind i32.eq
      local.get $p i32.load offset=4 local.get $owner i32.eq i32.and
      local.get $p i32.load offset=8 local.get $name i32.load offset=4 i32.eq i32.and if
        local.get $p i32.const 48 i32.add local.get $name i32.load
        local.get $p i32.load offset=8 call $equal if local.get $p return end
      end
      local.get $p local.get $p i32.load offset=12 i32.add local.set $p br $scan
    end end i32.const 0)
