  ;; The Io.* ABI names predate socket support. Dispatch by key, and
  ;; omit the unused arms so a socket-only guest needs no HTTP imports.
  (func (export "shiki_Http.body_close") (param $src i32) (param i32) (result i32)
    ;; Begin streams
    local.get $src i32.load8_u i32.const 128 i32.lt_u if
      local.get $src i32.const 0 call $tcp-close return
    end
    ;; End streams
    ;; Begin bodies
    local.get $src i32.const 0 call $body-close return
    ;; End bodies
    i32.const 5)
  (func $body-write (export "shiki_Http.body_write") (param $src i32) (param $s i32) (result i32)
    ;; Begin streams
    local.get $src i32.load8_u i32.const 128 i32.lt_u if
      local.get $src local.get $s call $tcp-write return
    end
    ;; End streams
    ;; Begin bodies
    local.get $src local.get $s local.get $src i32.load offset=12 call $body-writing return
    ;; End bodies
    i32.const 5)
  (func (export "shiki_Http.body_flush") (param $src i32) (param $s i32) (result i32)
    ;; Begin streams
    local.get $src i32.load8_u i32.const 128 i32.lt_u if
      ;; Plain TCP writes already flush before completion.
      local.get $src i64.load call $current i32.eqz if i32.const 5 return end
      local.get $s i32.const 9 i32.store offset=8 i32.const 4 return
    end
    ;; End streams
    ;; Begin bodies
    local.get $src local.get $s i32.const 0 call $body-writing return
    ;; End bodies
    i32.const 5)

  ;; A scan requests one byte at a time to avoid reading past the delimiter.
  ;; offset 36 holds the delimiter, 40 the remaining read allowance.
  (func (export "shiki_Http.body_read") (param $src i32) (param $s i32) (result i32)
    local.get $src i64.load offset=8 i64.const 1 i64.lt_s if i32.const 26 return end
    local.get $s global.get $receive-limit local.get $src i32.load offset=8
    local.get $src i64.load offset=8 global.get $receive-limit i64.extend_i32_u i64.gt_u select i32.store offset=40
    local.get $src local.get $s i32.const 18 call $body-reading)
  (func (export "shiki_Http.body_read_until") (param $src i32) (param $s i32) (result i32)
    local.get $src i64.load offset=8 i64.const 255 i64.gt_u if i32.const 27 return end
    local.get $src i64.load offset=16 i64.const 1 i64.sub global.get $receive-limit i64.extend_i32_u i64.ge_u if
      local.get $s global.get $receive-limit i32.store offset=40 i32.const 38 return
    end
    local.get $s local.get $src i32.load offset=8 i32.store offset=36
    local.get $s local.get $src i32.load offset=16 i32.store offset=40
    local.get $s local.get $src i32.load offset=16 i32.store offset=44
    local.get $src local.get $s i32.const 21 call $body-reading)
  (func (export "shiki_Http.body_read_line") (param $src i32) (param $s i32) (result i32)
    local.get $s i32.const 10 i32.store offset=36
    local.get $s global.get $receive-limit i32.const 2 i32.add i32.store offset=40
    local.get $s global.get $receive-limit i32.store offset=44
    local.get $src local.get $s i32.const 22 call $body-reading)
  (func $body-reading (param $src i32) (param $s i32) (param $kind i32) (result i32)
    (local $status i32)
    ;; Begin streams
    local.get $src i32.load8_u i32.const 128 i32.lt_u if
      local.get $src i64.load call $current i32.eqz if i32.const 5 return end
      ;; Io.read has Tcp.recv cancellation and EOF semantics. The phase
      ;; distinguishes a plain read from delimiter and line scans.
      local.get $s local.get $kind i32.store offset=4
      local.get $s i32.const 11 call $claim return
    end
    ;; End streams
    ;; Begin bodies
    local.get $src local.get $s local.get $kind call $body-claim local.tee $status if local.get $status return end
    global.get $b-mode i32.const 5 i32.eq if i32.const 4 return end
    global.get $b-input i32.eqz if i32.const 21 return end
    call $body-commit i32.const 3 return
    ;; End bodies
    i32.const 5)

  ;; Shared Io.read_line result. Preserve Some("") separately from EOF.
  (func $finish-line (param $s i32) (param $r i32) (param $limit i32) (result i32)
    (local $n i32) (local $p i32)
    local.get $r i32.load offset=4 local.tee $n i32.eqz if i32.const 0 return end
    local.get $r i32.load local.set $p
    local.get $p local.get $n i32.add i32.const 1 i32.sub i32.load8_u i32.const 10 i32.eq if
      local.get $n i32.const 1 i32.sub local.tee $n if
        local.get $p local.get $n i32.add i32.const 1 i32.sub i32.load8_u i32.const 13 i32.eq if
          local.get $n i32.const 1 i32.sub local.set $n
        end
      end
    end
    local.get $n local.get $limit i32.gt_u if
      local.get $s local.get $limit i32.store offset=40 i32.const 37 return
    end
    local.get $p local.get $n call $text-end local.get $n i32.ne if i32.const 28 return end
    local.get $r local.get $n i32.store offset=4
    local.get $n i32.eqz if local.get $r i32.const 1 i32.store end
    i32.const 0)
