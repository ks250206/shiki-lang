// Issue #618. Private prototype layouts. Nothing here is linked into, or
// included by, shiki-rt. DESIGN selects one of the compared layouts:
//   1 v3-separate   80 B Header, Slot[] in a second block (before #606)
//   2 v3-inline     80 B Header, Slot[] in the same block (#606, shipped)
//   3 typed80       80 B Header, packed typed fields
//   4 typed40       40 B Header, packed typed fields (side data relocated)
//   5 slots40       40 B Header, Slot[] inline. Attribution only: separates
//                   the Header effect from the payload effect.
#ifndef SHIKI_ABI_V4_EVAL_LAYOUT_H
#define SHIKI_ABI_V4_EVAL_LAYOUT_H
#include <stddef.h>
#include <stdint.h>

#ifndef DESIGN
#define DESIGN 2
#endif
#if DESIGN < 1 || DESIGN > 5
#error "DESIGN must be 1..5"
#endif
#define COMPACT (DESIGN >= 4)
#define TYPED (DESIGN == 3 || DESIGN == 4)

typedef uint32_t U;
typedef struct Header Header;
typedef struct Desc Desc;

// The Slot ABI is not a variable of this experiment: 48 bytes throughout.
typedef struct Slot {
  int64_t word;
  U kind, borrowed, inner;
  Header *owner;
  const void *ptr;
  union { size_t len; int64_t payload; } u;
} Slot;

#if !COMPACT
// Field for field the shipped v3 Header (verified by shipped_layout.c).
struct Header {
  size_t strong;
  U tag;
  unsigned depth : 24, layout : 8;
  size_t len, capacity, text_len;
  const Desc *descriptor;
  Header *pending;
  void *fields;
  size_t stride;
  size_t ascii_prefix;
};
#else
// pending       shares `strong`: it is live only once the count reached zero.
// text_len      shares `len`: the descriptor tells whether len counts children.
// stride        moves to the descriptor.
// capacity,
// ascii_prefix  move to a prefix of every growable payload (struct Growable).
struct Header {
  union { size_t strong; Header *pending; } rc;
  const Desc *descriptor;
  U tag;
  unsigned depth : 24, layout : 8;
  size_t len;
  void *fields;
};
typedef struct { size_t capacity, ascii_prefix; } Growable;
#endif

// How one typed field is stored. A view field keeps owner, interior address
// and length: Octets, String (cast from Octets), Array windows and their
// niche options are all legal field values with a nonzero offset.
typedef enum { F_BOOL, F_INT, F_F64, F_REF, F_VIEW } Code;
typedef struct { uint16_t offset; uint8_t code, kind; } Field;
struct Desc {
  const char *name;     // constructor literal, for display and diagnostics
  uint32_t size;        // payload bytes, or bytes per element when growable
  uint8_t align;        // payload alignment, a power of two up to 16
  uint8_t kind;         // logical kind of the value
  uint8_t layout;       // placement the constructor uses
  uint8_t finalize;     // host resource: give the handle back exactly once
  uint32_t nfields;
  uint64_t refs;        // bit w: payload word w holds an owner (words 0..63)
  const uint64_t *more; // further groups of 64 words, or null
  const Field *fields;
};

enum { UNIT, INTEGER, BOOLEAN, TEXT, ARRAY, RECORD, VARIANT, ENV, NODE, FLOAT64 = 79 };
enum { PAYLOAD_SEPARATE, PAYLOAD_INLINE, PAYLOAD_TABLE };
#define VALUE_DEPTH 100000u
#define ALIGN_UP(n, a) (((n) + (a) - 1) & ~(size_t)((a) - 1))
#define BASE(align) ALIGN_UP(sizeof(Header), align)

typedef char check_slot[sizeof(Slot) == 48 && offsetof(Slot, owner) == 24 &&
                        offsetof(Slot, ptr) == 32 && offsetof(Slot, u) == 40 ? 1 : -1];
typedef char check_header[sizeof(Header) == (COMPACT ? 40 : 80) ? 1 : -1];
#endif
