// Docs-generator signatures for built-in types that are intentionally kept
// outside the frozen Edition 2026 prelude snapshot (specification/edition-2026.json).
//
// Soa[T] (ADR 0109): struct-of-arrays container storing one shared Array column
// per field of a concrete struct T. User-declared types named `Soa` take
// precedence, so Soa is intentionally excluded from specification/edition-2026.json.
export const EXTRA_BUILTIN_METHODS = {
  'Soa.new': 'fn() -> Soa[T]',
  'Soa.with_capacity': 'fn(Int) -> Soa[T]',
  'Soa.from_array': 'fn(Array[T]) -> Soa[T]',
  'Soa.from_columns': 'fn(T { f: Array[F], ... }) -> Soa[T]',
  'Soa[T].len': 'fn() -> Int',
  'Soa[T].is_empty': 'fn() -> Bool',
  'Soa[T].get': 'fn(Int) -> Option[T]',
  'Soa[T].push': 'fn(T) -> Soa[T]',
  'Soa[T].pop': 'fn() -> Option[(T, Soa[T])]',
  'Soa[T].iter': 'fn() -> Iterator[T]',
  'Soa[T].to_array': 'fn() -> Array[T]',
}
