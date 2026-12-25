// TextMate scopes for the executable Shiki subset.
export default {
  name: 'shiki',
  scopeName: 'source.shiki',
  patterns: [
    { name: 'comment.line.double-slash', match: '//.*$' },
    { name: 'comment.block', begin: '/\\*', end: '\\*/', patterns: [{include: '$self'}] },
    { name: 'string.quoted.double', begin: '"', end: '"', patterns: [{name: 'constant.character.escape', match: '\\\\.'}] },
    { name: 'string.quoted.single', begin: "'", end: "'", patterns: [{name: 'constant.character.escape', match: '\\\\.'}] },
    { name: 'keyword.control', match: '\\b(theorem|axiom|ghost|lemma|by|exact|apply|trans|rfl|symm|simp|async|await|generator|yield|defer|comptime|macro|fn|if|else|return|break|continue|while|loop|match|let|mut|local(?=[ \\t]+(?:(?:mut|once)[ \\t]+)?[A-Za-z_]\\w*\\s*[:=,)])|(?<=\\blocal[ \\t])once(?=[ \\t]+[A-Za-z_]\\w*\\s*:)|(?:affine|linear)(?=\\s+(?:struct|enum)\\b)|dyn(?=[ \\t]+(?:[a-z_]\\w*\\.)*[A-Z])|struct|enum|module|pub|import|as|trait|impl|for|in|effect(?=\\s+[A-Z]\\w*\\s*[\\[({])|effects|assert|requires|ensures|decreases|invariant|newtype|where|(?:forall|exists)(?=\\s+[a-z_]\\w*\\s*:[^:]))\\b' },
    { name: 'constant.language', match: '\\b(true|false|result)\\b|@(?:test|describe|before_each|after_each)\\b' },
    { name: 'constant.numeric', match: '\\b(?:0x[0-9a-fA-F_]+|0o[0-7_]+|0b[01_]+|[0-9][0-9_]*(?:\\.[0-9][0-9_]*)?(?:[eE][+-]?[0-9][0-9_]*)?)(?:[iu](?:8|16|32|64|128)|bf16|f(?:16|32|64))?' },
    { name: 'entity.name.function', match: '\\b[a-z_][a-z0-9_]*(?=\\s*\\()' },
    { name: 'entity.name.type', match: '\\b[A-Z]\\w*' },
    { name: 'keyword.operator', match: '\\.\\.[<=]?|[-+*/%=|&<>!?^~]+' },
  ],
}
