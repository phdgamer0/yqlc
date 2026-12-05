// highlight.js language definition for YQL (mdBook 0.5 bundles highlight.js 10.1.1).
// Loaded after book.js, so the yql blocks are highlighted a second time here.
(function () {
  function yql(hljs) {
    var IDENT = '[A-Za-z_][A-Za-z0-9_]*';
    var ESC = { className: 'subst', begin: /\\./ };
    return {
      name: 'YQL',
      aliases: ['yql'],
      keywords: {
        keyword: 'fn let rec alias type if else match tx use as create table trigger and or not enum',
        literal: 'true false null _',
        built_in: 'sqlite postgres mysql tsql count sum avg min max abs ceil floor round greatest least ' +
          'now today days hours minutes seconds months years row_number raw fail skip',
        type: 'i32 i64 f64 bool String Decimal Date Time DateTime DateTimeTz Bytes Uuid Json Query'
      },
      contains: [
        { className: 'doctag', begin: /---(?!-)/, end: /$/, relevance: 0,
          contains: [{ className: 'code', begin: /`[^`]*`/ }] },
        hljs.COMMENT('--', '$'),
        hljs.COMMENT('/\\*', '\\*/', { contains: ['self'] }),
        { className: 'meta', begin: /#\s*(allow|warn|deny)\s*\(/, end: /\)/,
          contains: [hljs.QUOTE_STRING_MODE, { className: 'meta-keyword', begin: IDENT }] },
        { className: 'meta', begin: /#\s*(warn|deny)\s+(rows|ratio)\b/ },
        { className: 'meta', begin: /#\s*(impact\s+(on|off)|pedantic|strict|[A-Za-z_][A-Za-z0-9_]*(?=\s*=))/ },
        { className: 'meta', begin: /@[A-Za-z_][A-Za-z0-9_]*/ },
        { className: 'string', begin: /\b(datetime|date|time|uuid|b)"/, end: /"/, contains: [ESC] },
        { className: 'string', begin: /\b(datetime|date|time|uuid|b)'/, end: /'/, contains: [ESC] },
        { className: 'string', begin: /"/, end: /"/, contains: [ESC] },
        { className: 'string', begin: /'/, end: /'/, contains: [ESC] },
        { className: 'number', begin: /\b\d+(\.\d+)?(i32|i64|f64|d)?\b/ },
        // safety markers
        { className: 'keyword', begin: /\.\s*(all_rows|all_cols)(?=\()/, relevance: 10 },
        // methods: .where(...) .select(...)
        { className: 'title', begin: /\.\s*[A-Za-z_][A-Za-z0-9_]*(?=\s*\()/ },
        // columns: .Name, .Track.Name
        { className: 'attr', begin: /\.\s*[A-Za-z_][A-Za-z0-9_]*/ },
        // postfix fire: `!` before `;`, `}` or the end of the line
        { className: 'keyword', begin: /!(?!\s*=)(?=\s*(;|\}|--|\/\*|$))/, relevance: 10 },
        { className: 'operator', begin: /\?\?|\+\+|\/\/|=>|->|==|!=|<=|>=|&&|\|\|/, relevance: 0 },
        { className: 'title', begin: /\b[A-Za-z_][A-Za-z0-9_]*(?=\s*\()/, relevance: 0 }
      ]
    };
  }
  hljs.registerLanguage('yql', yql);
  document.querySelectorAll('code.language-yql').forEach(function (block) {
    block.className = 'language-yql';
    block.textContent = block.textContent;
    hljs.highlightBlock(block);
    block.classList.add('hljs');
  });
})();
