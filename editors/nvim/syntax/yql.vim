" Vim syntax file
" Language:   YQL (typesafe query language compiled to SQL by yqlc)
" Filenames:  *.yql
"
" Rule order matters: when several match/region items start at the same column the one defined
" LAST wins, and keywords beat matches that start at the same column. `.name` member access is
" therefore split into a `.` match whose nextgroup decides between marker, method and member,
" so that columns named like keywords (`.type`) are not highlighted as keywords.

if exists('b:current_syntax')
  finish
endif

let s:cpo_save = &cpo
set cpo&vim

syn case match
syn iskeyword @,48-57,_,192-255

" ---------------------------------------------------------------------------------------------
" Keywords
syn keyword yqlConditional  if else match
syn keyword yqlStorage      fn let alias type
syn keyword yqlStorageMod   rec
syn keyword yqlTx           tx
syn keyword yqlKeyword      use create table as
syn keyword yqlWordOperator and or not
syn keyword yqlBoolean      true false
syn keyword yqlNull         null
syn keyword yqlType         i32 i64 f64 bool String Decimal Date Time DateTime DateTimeTz Bytes Uuid Json Query
syn keyword yqlDialect      sqlite postgres mysql tsql
syn keyword yqlBuiltin      count sum avg min max abs ceil floor round greatest least now today
syn keyword yqlBuiltin      days hours minutes seconds months years row_number raw

syn match yqlWildcard '\<_\>'

" ---------------------------------------------------------------------------------------------
" Operators and the fire `!`
syn match yqlOperator '[-+*/%<>=]'
syn match yqlOperator '&&\|||'
syn match yqlOperator '=>\|->\|==\|<=\|>='
syn match yqlOperator '//\(\*\)\@!'
syn match yqlOperator '++'
syn match yqlOperator '??'
syn match yqlOptional '?\(?\)\@!'
syn match yqlLogicalNot '!'
syn match yqlOperator '!='
" Postfix fire: only before `;`, `}`, a comment, or the end of the line.
syn match yqlFire '!\(\s*=\)\@!\(\s*\(;\|}\|--\|/\*\|$\)\)\@='

" ---------------------------------------------------------------------------------------------
" Numbers: 18  18i32  1.5  3f64  0.99d ; any other suffix is an error (E0003)
syn match yqlNumber '\<\d\+\(\.\d\+\)\=' nextgroup=yqlNumberSuffix
syn match yqlNumberSuffix '\(i32\|i64\|f64\|d\)\>' contained
syn match yqlNumberError '\<\d\+\(\.\d\+\)\=\(\(i32\|i64\|f64\|d\)\>\)\@!\h\w*'

" ---------------------------------------------------------------------------------------------
" Strings, including the prefixed literals date"…" time"…" datetime"…" uuid"…" b"…"
syn match  yqlEscape      '\\[nrt0\\"'']' contained
syn match  yqlEscapeError '\\[^nrt0\\"'']' contained
syn region yqlString start=+"+ skip=+\\.+ end=+"+ contains=yqlEscape,yqlEscapeError
syn region yqlString start=+'+ skip=+\\.+ end=+'+ contains=yqlEscape,yqlEscapeError
syn region yqlTypedString start=+"+ skip=+\\.+ end=+"+ contained contains=yqlEscape,yqlEscapeError
syn region yqlTypedString start=+'+ skip=+\\.+ end=+'+ contained contains=yqlEscape,yqlEscapeError
syn match  yqlStringPrefix '\<\(datetime\|date\|time\|uuid\|b\)\ze["'']' nextgroup=yqlTypedString

" ---------------------------------------------------------------------------------------------
" Definitions
syn match yqlFnName      '\(\<fn\s\+\)\@<=\h\w*'
syn match yqlBindingName '\(\<let\s\+\(rec\s\+\)\=\|\<alias\s\+\)\@<=\(rec\>\)\@!\h\w*'
syn match yqlTypeName    '\(\<type\s\+\)\@<=\h\w*'
syn match yqlTypeName    '\(->\s*\)\@<=\h\w*'
syn match yqlTypeName    '\(\<Query\s*<\s*\)\@<=\h\w*'
syn match yqlStringLen   '\(\<String\s*<\s*\)\@<=\d\+\ze\s*>'
syn match yqlField       '\<\h\w*\ze\s*:'
syn match yqlParam       '\<\h\w*\ze\s*=>'
syn match yqlParam       '\((\s*\|,\s*\)\@<=\h\w*\ze\(\s*,\s*\h\w*\)*\s*)\s*=>'
syn match yqlFunction    '\<\h\w*\ze\s*('
" Capitalized name followed by `.` (Music.Track): a database handle.
syn match yqlDatabase    '\<\u\w*\ze\s*\.'

" Builtin calls must beat the generic yqlFunction match (keywords win over matches).
" Casts such as f64(x) stay yqlType via the keyword list.

" ---------------------------------------------------------------------------------------------
" Member access: `.` then a marker, a method, a column, or `tx`/`create`
syn match yqlDot '\.\ze\s*\h' nextgroup=yqlMarker,yqlQueryMethod,yqlMethod,yqlMethodCall,yqlDotKeyword,yqlMember skipwhite
syn match yqlMember      '\h\w*' contained
syn match yqlMethodCall  '\h\w*\ze\s*(' contained
syn match yqlDotKeyword  '\<\(tx\|create\)\>\(\s*(\)\@!' contained
syn match yqlMethod      '\<\(contains\|starts_with\|ends_with\|like\|lower\|upper\|len\|trim\|substr\|repeat\|in\|between\|is_null\|is_some\|asc\|desc\|year\|month\|day\|hour\|minute\|second\|date\|diff_days\|diff_seconds\|weekday\|format\|replace\|find\)\ze\s*(' contained
syn match yqlQueryMethod '\<\(where\|select\|join\|left_join\|right_join\|full_join\|cross_join\|group_by\|order_by\|limit\|offset\|distinct\|first\|union_all\|union\|intersect\|except\|insert\|update\|delete\|returning\|on_conflict\|ignore\|truncate\|drop\|add_column\|rename_column\|drop_column\|add_index\|exists\|over\)\ze\s*(' contained
syn match yqlMarker      '\<all_\(rows\|cols\)\ze\s*(' contained

" ---------------------------------------------------------------------------------------------
" Directives and attributes
syn match  yqlDirective   '#\s*\h\w*'
syn match  yqlDbDirective '#\s*\h\w*\ze\s*=\(=\)\@!'
syn match  yqlDirective   '#\s*\(warn\|deny\)\ze\s\+\(rows\|ratio\)\>' nextgroup=yqlThreshold skipwhite
syn match  yqlThreshold   '\<\(rows\|ratio\)\>' contained
syn match  yqlDirective   '#\s*impact\ze\s\+\(on\|off\)\>' nextgroup=yqlSwitch skipwhite
syn match  yqlSwitch      '\<\(on\|off\)\>' contained
syn region yqlAttribute matchgroup=yqlAttributeDelim start='#\s*\(allow\|warn\|deny\)\s*(' end=')' contains=yqlLintName,yqlString,yqlComment,yqlBlockComment keepend
syn match  yqlLintName    '\<\h\w*\>' contained
syn match  yqlColumnAttr  '@\s*\h\w*'

" ---------------------------------------------------------------------------------------------
" Comments (defined last so they win over everything that starts at the same column)
syn keyword yqlTodo TODO FIXME XXX NOTE contained
syn match  yqlComment    '--.*$' contains=yqlTodo,@Spell
syn match  yqlDocComment '---\(-\)\@!.*$' contains=yqlTodo,yqlDocCode,@Spell
syn match  yqlDocCode    '`[^`]*`' contained
" Block comments nest: the region contains itself.
syn region yqlBlockComment start='/\*' end='\*/' contains=yqlBlockComment,yqlTodo,@Spell fold extend

syn sync ccomment yqlBlockComment minlines=50

" ---------------------------------------------------------------------------------------------
hi def link yqlConditional    Conditional
hi def link yqlStorage        StorageClass
hi def link yqlStorageMod     StorageClass
hi def link yqlTx             Statement
hi def link yqlKeyword        Keyword
hi def link yqlDotKeyword     Keyword
hi def link yqlWordOperator   Operator
hi def link yqlBoolean        Boolean
hi def link yqlNull           Constant
hi def link yqlWildcard       Special
hi def link yqlType           Type
hi def link yqlTypeName       Type
hi def link yqlStringLen      Number
hi def link yqlOptional       Type
hi def link yqlDialect        Function
hi def link yqlBuiltin        Function
hi def link yqlFunction       Function
hi def link yqlFnName         Function
hi def link yqlBindingName    Identifier
hi def link yqlParam          Identifier
hi def link yqlField          Identifier
hi def link yqlDatabase       Structure
hi def link yqlOperator       Operator
hi def link yqlLogicalNot     Operator
hi def link yqlFire           Exception
hi def link yqlNumber         Number
hi def link yqlNumberSuffix   Type
hi def link yqlNumberError    Error
hi def link yqlString         String
hi def link yqlTypedString    Constant
hi def link yqlStringPrefix   Type
hi def link yqlEscape         SpecialChar
hi def link yqlEscapeError    Error
hi def link yqlMember         Identifier
hi def link yqlMethodCall     Function
hi def link yqlMethod         Function
hi def link yqlQueryMethod    Statement
hi def link yqlMarker         Special
hi def link yqlDirective      PreProc
hi def link yqlDbDirective    PreProc
hi def link yqlThreshold      Constant
hi def link yqlSwitch         Constant
hi def link yqlAttributeDelim PreProc
hi def link yqlLintName       Constant
hi def link yqlColumnAttr     PreProc
hi def link yqlTodo           Todo
hi def link yqlComment        Comment
hi def link yqlDocComment     SpecialComment
hi def link yqlDocCode        SpecialComment
hi def link yqlBlockComment   Comment

let b:current_syntax = 'yql'

let &cpo = s:cpo_save
unlet s:cpo_save
