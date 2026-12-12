// TextMate scopes for the executable Shiki subset.
export default {
  name: 'shiki',
  scopeName: 'source.shiki',
  patterns: [
    { name: 'comment.line.double-slash', match: '//.*$' },
    { name: 'comment.block', begin: '/\\*', end: '\\*/', patterns: [{include: '$self'}] },
    { name: 'string.quoted.double', begin: '"', end: '"', patterns: [{name: 'constant.character.escape', match: '\\\\.'}] },
    { name: 'string.quoted.single', begin: "'", end: "'", patterns: [{name: 'constant.character.escape', match: '\\\\.'}] },
    { name: 'keyword.control', match: '\\b(theorem|axiom|by|exact|apply|trans|rfl|symm|simp|async|await|fn|if|else|return|break|continue|while|match|let|mut|affine(?=\\s+struct\\b)|struct|enum|module|pub|import|as|trait|impl|for|in|effects|assert|requires|ensures|decreases|invariant|newtype|where)\\b' },
    { name: 'constant.language', match: '\\b(true|false|result)\\b|@test' },
    { name: 'constant.numeric', match: '\\b[0-9][a-zA-Z0-9_]*(?:\\.[0-9]+)?' },
    { name: 'entity.name.function', match: '\\b[a-z_][a-z0-9_]*(?=\\s*\\()' },
    { name: 'entity.name.type', match: '\\b[A-Z]\\w*' },
    { name: 'keyword.operator', match: '[-+*/%=|&<>!?]+' },
  ],
}
