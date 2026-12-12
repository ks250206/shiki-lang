# ADR 0017 — Complex components and SI expressions

A bare `Complex(re, im)` call infers the common component type F64 or Quantity[F64, U]. Existing user declarations take precedence over the built-in constructor and type. The representation preserves both components and the canonical dimension. A complex pair of plain doubles is distinct from one with explicitly dimensionless quantities.

Addition and subtraction require equal types. Multiplication and division combine signed 16-bit SI exponents, with a compile-time diagnostic on overflow. Complex arithmetic supports another complex number or a quantity. A real F64 factor may multiply either side or divide a scientific scalar. Negation preserves type. Component extraction and magnitude preserve the component dimension. Phase is atan2(im, re) in radians. Conjugation negates the imaginary part. The IEEE 754 finite check covers both components.

Unit expressions support parentheses, left-associative products and quotients and integer exponents. Hz aliases Hertz. Prefix constructors and accessors use one explicit scale for the whole quantity. No automatic prefix conversion is inferred from an identifier. See [the worked example](../examples/complex.shiki) and [cross-target fixtures](../tests/conformance/complex.shiki).
