# The YQL Programming Language

*A guide to writing safe, typed queries that compile to SQL.*

---

## Contents

- [Preface](#preface)
- [0. Start Here: YQL for Beginners](#0-start-here-yql-for-beginners)
- [1. Getting Started](#1-getting-started)
- [2. A Tour of YQL](#2-a-tour-of-yql)
- [3. Programs and Statements](#3-programs-and-statements)
- [4. Safety Markers](#4-safety-markers)
- [5. Literals](#5-literals)
- [6. Types](#6-types)
- [7. Nothing at All: Nullability](#7-nothing-at-all-nullability)
- [8. Expressions](#8-expressions)
- [9. Queries](#9-queries)
- [10. Joining Tables](#10-joining-tables)
- [11. Grouping and Aggregates](#11-grouping-and-aggregates)
- [12. Naming Things: Aliases](#12-naming-things-aliases)
- [13. Functions](#13-functions)
- [14. Changing Data](#14-changing-data)
- [15. Changing the Schema](#15-changing-the-schema)
- [16. Diagnostics and Lints](#16-diagnostics-and-lints)
- [17. The Compiler](#17-the-compiler)
- [18. Notes on SQLite](#18-notes-on-sqlite)
- [19. Cookbook](#19-cookbook)
- [20. Tooling](#20-tooling)
- [Appendix A. Grammar](#appendix-a-grammar)
- [Appendix B. Operator Precedence](#appendix-b-operator-precedence)
- [Appendix C. Error Codes](#appendix-c-error-codes)
- [Appendix D. Lints](#appendix-d-lints)
- [Appendix E. What Is Not Implemented Yet](#appendix-e-what-is-not-implemented-yet)
- [Appendix F. Function and Method Reference](#appendix-f-function-and-method-reference)

---

## Preface

SQL is one of the most successful languages ever designed, and one of the easiest to misuse.
A missing `WHERE` turns `DELETE FROM users WHERE id = 7` into an empty table. `price = NULL`
quietly matches nothing. `'1' = 1` is true on some databases and false on others. A string glued
into a query becomes an injection. None of these is a syntax error. The database runs them all
without complaint.

YQL is a small language that keeps SQL's power but moves these mistakes to **compile time**. You
write queries the way you write code in a modern programming language: values have types, methods
chain, and functions take parameters. The YQL compiler, `yqlc`, checks every query against the
**real schema of your database** and produces plain SQL that you can ship, review, or hand to your
application.

Four principles shape the whole language:

1. **Nothing dangerous happens by accident.** Reading every row, returning every column,
   comparing with `NULL`, mixing types: each of these is either impossible or has to be written
   explicitly.
2. **Types are exact.** There are no implicit conversions, not even from an integer to a float.
3. **The compiler explains itself.** Every error has a code, points at the exact source, and
   suggests a fix where one exists.
4. **The output is ordinary SQL.** There is no runtime and no driver. You can read every line yqlc
   produces.

This book teaches YQL from the ground up. If you have never used a database, start with chapter 0:
it explains tables, rows, types and NULL, and takes you from your first query to joins, grouping,
writes and functions. Chapters 1 and 2 get you running. Chapters 3 to 9 cover
the core language: statements, the safety rules, values, types, NULL, expressions and queries.
Chapters 10 to 15 build on them with joins, grouping, reusable definitions, writes and schema
changes. Chapters 16 to 18 are about the tool itself, and chapter 19 collects complete, realistic programs. The
appendices are references to come back to; Appendix F lists every function and method with an
example for each.

Every example uses the *Chinook* sample database (a music store) in
`test_db/Chinook_Sqlite.sqlite`, and every YQL example in this book is compiled by the test suite
(`cargo test --test book`). If an example here doesn't compile, that's a bug.

> **Conventions.** Examples assume the database is declared as `Music` (§3.4). Where the
> generated SQL helps understanding, it is shown below the YQL, copied from the compiler's output
> (long column lists are shortened with `…`). Examples that YQL rejects are marked with the error
> code they produce, and the reason is explained next to them. Chinook's tables declare their
> column types but nothing enforces them, so yqlc would normally check every value it reads from
> them when the statement runs (§18.5). Chinook's data is known to be good, so the examples also
> assume the file says `#allow(unenforced_types, "Chinook dates are canonical");`, which skips
> those checks. The checks on parameters always stay, and they show up in the SQL of every
> exported function.
>
> The Chinook tables used most often are `Track(TrackId, Name, AlbumId?, MediaTypeId, GenreId?,
> Composer?, Milliseconds, Bytes?, UnitPrice)`, `Album(AlbumId, Title, ArtistId)`,
> `Artist(ArtistId, Name?)`, `Genre(GenreId, Name?)`, `Employee(EmployeeId, LastName, …,
> ReportsTo?)`, `Customer(CustomerId, FirstName, LastName, …, Email, SupportRepId?)`,
> `Invoice(InvoiceId, CustomerId, InvoiceDate, …, Total)` and `InvoiceLine(InvoiceLineId,
> InvoiceId, TrackId, UnitPrice, Quantity)`. A `?` marks a nullable column.

---

## 0. Start Here: YQL for Beginners

This chapter is for you if you have never used a database. It assumes no knowledge of SQL, and
none of YQL. It builds up from "what is a table" to writing queries, joining tables, counting,
changing data and writing functions that an application can call. Every other chapter of the book
goes deeper into one piece of what you see here, and each section ends with a pointer to it.

If you already know SQL, skip to chapter 1: YQL will feel familiar, and chapter 2 shows it side by
side with the SQL it produces.

- [0.1 What is a database?](#01-what-is-a-database)
- [0.2 What is a query? What is SQL? Why YQL?](#02-what-is-a-query-what-is-sql-why-yql)
- [0.3 Your first program](#03-your-first-program)
- [0.4 Reading rows: `where` and `select`](#04-reading-rows-where-and-select)
- [0.5 Putting rows in order, and taking a few](#05-putting-rows-in-order-and-taking-a-few)
- [0.6 Missing values: NULL](#06-missing-values-null)
- [0.7 Combining tables: joins](#07-combining-tables-joins)
- [0.8 Counting and grouping](#08-counting-and-grouping)
- [0.9 Changing data](#09-changing-data)
- [0.10 Functions: queries your application can call](#010-functions-queries-your-application-can-call)
- [0.11 Reading an error](#011-reading-an-error)
- [0.12 Where to go next](#012-where-to-go-next)

### 0.1 What is a database?

A **database** is a program that stores information and answers questions about it. Your phone's
contacts, a shop's orders and a music library are all stored this way. The information lives in
**tables**.

A table is a grid, like one sheet of a spreadsheet. Each **row** describes one thing, and each
**column** describes one property that every row has. Here is a small part of the `Artist` table of
the *Chinook* music store, the database this whole book uses:

```text
ArtistId  Name
--------  -----------------
       1  AC/DC
       2  Accept
       3  Aerosmith
       4  Alanis Morissette
```

The table has two columns, `ArtistId` and `Name`, and these four rows (there are 275 in all). Row 1 says:
"there is an artist with id 1, and it is called AC/DC".

The `ArtistId` is the row's **key**. No two artists share it, so a key names exactly one row.
Keys are how tables refer to each other. The `Album` table says which artist made each album by
storing the artist's key in its `ArtistId` column:

```text
AlbumId  Title                                  ArtistId
-------  -------------------------------------  --------
      1  For Those About To Rock We Salute You         1
      2  Balls to the Wall                             2
      3  Restless and Wild                             2
      4  Let There Be Rock                             1
```

Albums 1 and 4 belong to artist 1 (AC/DC). Albums 2 and 3 belong to artist 2 (Accept). Nothing
is written twice: the name "Accept" is stored once, in `Artist`, and `Album` only points at it.
A column that holds another table's key is called a **foreign key**.

The most important table is `Track`, the songs. These are the columns we will use:

```text
TrackId  Name                                     AlbumId  GenreId  Milliseconds  UnitPrice
-------  ---------------------------------------  -------  -------  ------------  ---------
      1  For Those About To Rock (We Salute You)        1        1        343719       0.99
      2  Balls to the Wall                              2        1        342562       0.99
      3  Fast As a Shark                                3        1        230619       0.99
```

Chinook has 3503 tracks. The `AlbumId` of a track is a foreign key to `Album`, and the `GenreId` one to
`Genre` (`Genre(GenreId, Name)` holds `1 Rock`, `2 Jazz`, `3 Metal`, …). `Track` has one more column, `Composer`,
which is not filled in for every track:

```text
TrackId  Name                                   Composer
-------  -------------------------------------  ----------------------------
     62  Real Thing                             Jerry Cantrell, Layne Staley
     63  Desafinado                             NULL
     64  Garota De Ipanema                      NULL
     65  Samba De Uma Nota Só (One Note Samba)  NULL
```

(The text `NULL` stands for an empty cell here. `sqlite3` shows it as blank space. The next
paragraphs explain what it means.)

Other tables you will meet: `Genre(GenreId, Name)`, `Customer(CustomerId, FirstName, LastName,
Email, Country, …)` and `Invoice(InvoiceId, CustomerId, InvoiceDate, Total, …)`. An invoice belongs
to a customer in the same way an album belongs to an artist.

**Types.** Every column holds one *kind* of value, called its **type**. `Name` holds text,
`Milliseconds` holds whole numbers, `UnitPrice` holds a price, `InvoiceDate` holds a date and
time. The database knows the types, and YQL reads them from it. The ones you will see first:

| YQL type | What it holds | Example |
|---|---|---|
| `i64` | a whole number | `343719` |
| `f64` | a number with a fraction (approximate) | `2.5` |
| `Decimal` | an exact decimal number, used for money | `0.99d` |
| `String` | text | `"AC/DC"` |
| `bool` | true or false | `true` |
| `Date`, `DateTime` | a calendar date, a date with a time | `date"2021-01-01"` |

(`i64` means "integer of 64 bits". You will not need to think about the bits.)

**NULL.** A cell can also be **empty**: the database stores a special value, `NULL`, that means
"there is no value here". Track 63, `Desafinado`, has no composer in the data. That is not the
same as an empty text `""`, and not the same as `0`: it means "unknown or not applicable".
A column may hold NULL only if it is declared that way. In YQL the type of such a column ends in a
question mark: `Composer` is `String<220>?` (text of at most 220 characters, or NULL) and `Name`,
which is always there, is `String<200>`. The
question mark is the single most important symbol in the language, and §0.6 explains why.

> **In the book:** types are chapter 6, NULL is chapter 7.

### 0.2 What is a query? What is SQL? Why YQL?

A **query** is a question you ask the database: "which tracks are longer than ten minutes?", "how
many albums does each artist have?", "what is customer 5's email address?". A query is *not*
a loop you write over the rows. You describe the rows you want, and the database finds them.

Almost every database in the world understands one language for this, **SQL** (often pronounced
"sequel"). A SQL query looks like English:

```sql
SELECT "Name", "Milliseconds" FROM "Track" WHERE "Milliseconds" > 5000000;
```

That says: from the `Track` table, keep the rows whose `Milliseconds` is more than five million,
and show their `Name` and `Milliseconds`. The database runs it and returns a table of results:

```text
Name                     Milliseconds
-----------------------  ------------
Occupation / Precipice        5286953
Through a Looking Glass       5088838
```

SQL is powerful, but the database checks very little *before* it runs. A misspelled column is
caught when the query runs. Forgetting the `WHERE` in an `UPDATE` or `DELETE` is not caught at all:
the database obediently changes or erases **every row**. Comparing with a missing value quietly
drops rows. These mistakes usually show up when an application is already in use.

**YQL** is a language that compiles to SQL. You write the query in YQL; the compiler, `yqlc`, checks
it against your database's real tables and types, and only if everything is right does it write the
SQL for you. The compiler runs **before** your program, which is why it is called an
*ahead-of-time* compiler. The SQL you get is plain and readable; you give it to your database (or
your application) the way you would any SQL.

```text
   your .yql file  ──►  yqlc (checks it)  ──►  .sql file  ──►  the database runs it
                         │
                         └─ a mistake? you get an error message, and no SQL is written
```

The same query in YQL looks like this:

```yql
Music.Track.where(.Milliseconds > 5000000).select(.Name, .Milliseconds)!;
```

Read it from left to right: take the table `Track` of the database `Music`, keep the rows where
`Milliseconds` is more than 5000000, choose the columns `Name` and `Milliseconds`, and run it
(`!`). If you misspell `Milliseconds`, or compare it with a text, or leave out the filter, `yqlc`
tells you at once, and tells you how to fix it.

> **In the book:** the philosophy is in the Preface, and chapter 2 is a quick tour.

### 0.3 Your first program

You need two things: the compiler and a database to read. The book's examples use Chinook, which
is in the repository as `test_db/Chinook_Sqlite.sqlite`. It is a **SQLite** file. SQLite is the
smallest database there is: the whole database is one file, with no server to install. You also
need the `sqlite3` command-line tool to run the SQL (most systems have it; if yours does not, install
the package named `sqlite3`).

Build the compiler from the repository root (§1.1):

```text
$ cargo build --release
$ ./target/release/yqlc --version
```

Make a file called `first.yql` in the repository root:

```text
#Music = sqlite("test_db/Chinook_Sqlite.sqlite");
#allow(unenforced_types, "Chinook dates are canonical");

Music.Genre.all_rows().all_cols().limit(5)!;
```

Every program starts with a line that **names a database**. `#Music = sqlite("…")` says: from here
on, `Music` means this SQLite file. The name is yours to choose. `yqlc` opens the file and reads the
list of its tables and their types, which is what lets it check everything that follows. (The
second line, `#allow(…)`, switches off a safety check that is useful for your own data and
unnecessary for Chinook; §18.5 explains it. Put it in every file in this chapter.)

Then comes the first **statement**: `Music.Genre` is the table, `.all_rows().all_cols()` says "all of the
rows and all of the columns" (§0.4 explains why you have to say it), `.limit(5)` stops after five rows and
the `!` runs it. Every statement ends with `;`.

Compile it:

```text
$ ./target/release/yqlc -c first.yql -o first.sql
$ cat first.sql
-- Generated by yqlc 0.1.1 from first.yql. Do not edit.
-- database: Music (sqlite)

-- statement 1
SELECT "Genre"."GenreId", "Genre"."Name" FROM "Genre" LIMIT 5;
```

Hand it to SQLite to run it:

```text
$ sqlite3 -header -column test_db/Chinook_Sqlite.sqlite < first.sql
GenreId  Name
-------  ------------------
      1  Rock
      2  Jazz
      3  Metal
      4  Alternative & Punk
      5  Rock And Roll
```

That is the whole cycle: **write YQL, compile it to SQL, run the SQL**. (A real application would
use a SQLite library to run the SQL instead of the `sqlite3` tool; §0.10 and §17.4 explain how an
application gets queries from `yqlc`.)

If the file has a mistake, `yqlc` prints a message and writes no SQL at all. Try changing `Genre`
to `Genr`:

```yql error=E0201
Music.Genr.all_rows().all_cols()!;
```

```text
error[E0201]: unknown table `Genr` in `Music`
 --> app.yql:3:7
  |
3 | Music.Genr.all_rows().all_cols()!;
  |       ^^^^ no such table
  |
  = help: did you mean `Genre`?
  |
3 | Music.Genre.all_rows().all_cols()!;
  |       ~~~~~
```

(`yqlc explain E0201` prints a longer explanation of any error code.)

> **In the book:** chapter 1 (installation, the command line) and §3.4 (database handles).

### 0.4 Reading rows: `where` and `select`

A query **starts from a table** and then refines it with **methods**, written with a dot, one after
another. Each method takes the rows it receives and hands a changed set on to the next, like
stations on an assembly line. The two you need most:

- `.where(condition)` keeps only the rows for which the condition is true.
- `.select(column, …)` chooses which columns to show.

Inside these methods a leading dot means "the current row": `.Milliseconds` is the `Milliseconds`
of the row being looked at. Conditions use the operators you know: `==` (equal, written
with two equal signs), `!=`, `<`, `<=`, `>`, `>=`, and `&&` ("and") and `||` ("or").

```yql
Music.Album.where(.ArtistId == 1).all_cols()!;
```

```sql
SELECT "Album"."AlbumId", "Album"."Title", "Album"."ArtistId" FROM "Album" WHERE "Album"."ArtistId" = 1;
```

```text
AlbumId  Title                                  ArtistId
-------  -------------------------------------  --------
      1  For Those About To Rock We Salute You         1
      4  Let There Be Rock                             1
```

Notice that there is no `.select(…)` here. Instead there is **`.all_cols()`**, which says "return every column". Now
choose columns, and combine conditions:

```yql
Music.Track.where(.TrackId <= 3).select(.Name, .Milliseconds, .UnitPrice)!;
Music.Track.where(.Milliseconds > 5000000 || .TrackId == 1).select(.TrackId, .Name)!;
```

```sql
SELECT "Track"."Name", "Track"."Milliseconds", "Track"."UnitPrice" FROM "Track" WHERE "Track"."TrackId" <= 3;
SELECT "Track"."TrackId", "Track"."Name" FROM "Track" WHERE ("Track"."Milliseconds" > 5000000) OR ("Track"."TrackId" = 1);
```

```text
Name                                     Milliseconds  UnitPrice
---------------------------------------  ------------  ---------
For Those About To Rock (We Salute You)        343719       0.99
Balls to the Wall                              342562       0.99
Fast As a Shark                                230619       0.99

TrackId  Name
-------  ---------------------------------------
      1  For Those About To Rock (We Salute You)
   2820  Occupation / Precipice
   3224  Through a Looking Glass
```

The pieces of the SQL carry the same words: `FROM` the table, `WHERE` the condition, and
`SELECT` the columns. YQL simply writes them in the order you think of them. (The `"Track"."Name"`
form is how yqlc always writes a column in SQL: the table, a dot, the column, so it never gets
confused when several tables are involved.)

You can compute new columns and give them a name with `as`:

```yql
Music.Track.where(.TrackId <= 3).select(.Name, .Milliseconds // 1000 as seconds)!;
```

`//` is whole-number division. The result has a column named `seconds`: 343, 342 and 230.

**Two safety rules.** If you ask a question with no filter, you are asking for *everything*, and
that is usually a mistake: a table with ten million rows would be read into memory. If you
`select` nothing, you get *all the columns*, including ones you did not need. YQL makes you say so:

- A query with no `where` must say **`.all_rows()`**, right after the table.
- A query with no `.select(…)` must say **`.all_cols()`**.

Forgetting either is an error, and the compiler tells you what to write:

```yql error=E0305
Music.Track.all_rows()!;
```

```text
error[E0305]: a query without `.select(...)` needs `.all_cols()`
 --> app.yql:3:1
  |
3 | Music.Track.all_rows()!;
  | ^^^^^^^^^^^^^^^^^^^^^^ this returns every column of `Track`
  |
  = note: selecting all columns must be explicit
  = help: if you really want every column, say so
  |
3 | Music.Track.all_rows().all_cols()!;
  |                       +++++++++++
  = help: or pick the columns you need
  |
3 | Music.Track.all_rows().select(.TrackId, .Name)!;
  |                       ++++++++++++++++++++++++
```

(The `3` is the line number; the lines above it are the database and `#allow` lines of the file.)
The markers also have to be true. Writing `.all_rows()` on a query that has a `where` is an error too, because
the marker would say something that is not so:

```yql error=E0306
Music.Track.where(.TrackId == 1).all_rows().select(.Name)!;
```

```text
error[E0306]: redundant `.all_rows()`
 --> app.yql:3:33
  |
3 | Music.Track.where(.TrackId == 1).all_rows().select(.Name)!;
  |                                 ^^^^^^^^^^^ `.all_rows()` is not needed
  |            --------------------- the query is filtered here
  |
  = note: safety markers are only allowed where they acknowledge something; a redundant one is an error
  = help: remove `.all_rows()`
```

Other common slips and what `yqlc` says about them:

```yql error=E0202
Music.Track.where(.Nme == "x").select(.Name)!;
```

```text
error[E0202]: unknown column `Nme` on `Track`
 --> app.yql:3:20
  |
3 | Music.Track.where(.Nme == "x").select(.Name)!;
  |                    ^^^ no such column
  |
  = help: did you mean `Name`?
```

```yql error=E0301
Music.Track.where(.Name == 5).select(.Name)!;
```

```text
error[E0301]: mismatched types: `String<200>` == `i64`
 --> app.yql:3:28
  |
3 | Music.Track.where(.Name == 5).select(.Name)!;
  |                            ^ this is `i64`
  |                   ----- this is `String<200>`
  |
  = note: YQL never converts types implicitly
```

The second is the heart of YQL: **types are exact**. A text is never a number, and an
integer is not a price. SQL would run `Name = 5` happily and find nothing; YQL refuses. (`String<200>` is
text of at most 200 characters, the declared length of `Name`.) A price column is a `Decimal`, so the literal must be one too:
write `0.99d`, not `1`:

```yql error=E0301
Music.Track.where(.UnitPrice > 1).select(.Name).limit(3)!;
```

```yql
Music.Track.where(.UnitPrice > 1d).select(.Name).limit(3)!;
```

And the last mistake every beginner makes: forgetting the `!`. A query is only a *description* of
rows until you fire it. Without the `!`, the compiler says the query is never run (E0105):

```yql error=E0105
Music.Track.where(.TrackId == 1).select(.Name);
```

> **In the book:** §3.5 (firing), chapter 4 (markers), §8.1 and §8.4 (operators), §9.1 to §9.3 (the shape of a query, filtering, selecting).

### 0.5 Putting rows in order, and taking a few

A database does not promise any order for the rows it returns. If the order matters, ask for it
with `.order_by(…)`. Add `.desc()` to a key to sort from largest to smallest:

```yql
Music.Track.where(.TrackId < 5).order_by(.Name).select(.TrackId, .Name)!;
Music.Track.where(.TrackId < 5).order_by(.Name.desc()).select(.TrackId, .Name)!;
```

```sql
SELECT "Track"."TrackId", "Track"."Name" FROM "Track" WHERE "Track"."TrackId" < 5 ORDER BY "Track"."Name";
SELECT "Track"."TrackId", "Track"."Name" FROM "Track" WHERE "Track"."TrackId" < 5 ORDER BY "Track"."Name" DESC;
```

```text
TrackId  Name                                     TrackId  Name
-------  ---------------------------------------  -------  ---------------------------------------
      2  Balls to the Wall                              4  Restless and Wild
      3  Fast As a Shark                                1  For Those About To Rock (We Salute You)
      1  For Those About To Rock (We Salute You)        3  Fast As a Shark
      4  Restless and Wild                              2  Balls to the Wall
```

(The two result tables are shown side by side.) To get only the first few rows, add
**`.limit(n)`**, and to skip some first, **`.offset(n)`**. Together they make *pages*: the "top 3
longest tracks", then the next 3:

```yql
Music.Track.all_rows().order_by(.Milliseconds.desc()).limit(3).select(.Name, .Milliseconds)!;
Music.Track.all_rows().order_by(.Milliseconds.desc()).limit(3).offset(3).select(.Name, .Milliseconds)!;
```

```sql
SELECT "Track"."Name", "Track"."Milliseconds" FROM "Track" ORDER BY "Track"."Milliseconds" DESC LIMIT 3;
SELECT "Track"."Name", "Track"."Milliseconds" FROM "Track" ORDER BY "Track"."Milliseconds" DESC LIMIT 3 OFFSET 3;
```

```text
Name                         Milliseconds        Name                          Milliseconds
---------------------------  ------------        ----------------------------  ------------
Occupation / Precipice            5286953        The Man With Nine Lives            2956998
Through a Looking Glass           5088838        Battlestar Galactica, Pt. 2        2956081
Greetings from Earth, Pt. 1       2960293        Battlestar Galactica, Pt. 1        2952702
```

Two things to notice. `.limit(3)` does **not** count as a filter: you still need `.all_rows()`,
because the database must look at every row to know which three are the longest. And
`.first()` is `.limit(1)` for the case where you want one row, or none. Use it with a
`where` that names a single row (a key):

```yql
Music.Track.where(.TrackId == 1).select(.Name).first()!;
```

> **In the book:** §9.4 (ordering), §9.5 (limits), §9.6 (distinct).

### 0.6 Missing values: NULL

Chinook's `Composer` column is `String?`: the question mark says "may be NULL". 977 of the 3503
tracks have no composer. Why does YQL care so much?

In SQL, NULL means "unknown", and a comparison with an unknown value is itself unknown, neither true
nor false. `Composer = 'AC/DC'` is unknown for a track without a composer, and a `WHERE` keeps
only the rows where the answer is *true*, so such a track silently vanishes. `Composer <> 'AC/DC'`
makes it vanish too: it is neither equal nor different. This is the source of an endless list of
real bugs ("why are these customers missing from my report?").

YQL's answer: a value of type `T?` **cannot be used where a `T` is expected**. You must say what a
missing value should mean. Comparing a nullable column directly is an error:

```yql error=E0302
Music.Track.where(.Composer == "AC/DC").select(.Name)!;
```

```text
error[E0302]: `String<220>?` may be NULL and cannot be used in a comparison
 --> app.yql:3:19
  |
3 | Music.Track.where(.Composer == "AC/DC").select(.Name)!;
  |                   ^^^^^^^^^ this is `String<220>?`
  |
  = note: NULL never compares equal to anything in SQL, so rows would silently disappear or produce NULL
  = help: provide a default for NULL
  |
3 | Music.Track.where((.Composer ?? "") == "AC/DC").select(.Name)!;
  |                   ~~~~~~~~~~~~~~~~~
  = help: or test it first: values are not NULL after `x.is_some() && …`, in `if x.is_some() { … }`, and after `.where(x.is_some())`
```

The tools, using tracks 62 to 65 as the example (their composers are
`Jerry Cantrell, Layne Staley`, and three missing ones):

| You write | It means | In SQL |
|---|---|---|
| `x ?? "none"` | `x`, or `"none"` when `x` is NULL | `COALESCE(x, 'none')` |
| `x.is_null()` | is there no value? | `x IS NULL` |
| `x.is_some()` | is there a value? | `x IS NOT NULL` |
| `x.is(y)` | equal to `y`, where "NULL equals NULL" | `x IS y` |

```yql
Music.Track.where(.TrackId >= 62 && .TrackId <= 65).select(.TrackId, .Composer ?? "(none)" as composer)!;
Music.Track.where(.Composer.is_null()).select(.TrackId, .Name).limit(3)!;
Music.Track.where(.Composer.is_some()).select(.TrackId, .Composer).limit(1)!;
```

```sql
SELECT "Track"."TrackId", COALESCE("Track"."Composer", '(none)') AS "composer" FROM "Track" WHERE ("Track"."TrackId" >= 62) AND ("Track"."TrackId" <= 65);
SELECT "Track"."TrackId", "Track"."Name" FROM "Track" WHERE "Track"."Composer" IS NULL LIMIT 3;
SELECT "Track"."TrackId", "Track"."Composer" FROM "Track" WHERE "Track"."Composer" IS NOT NULL LIMIT 1;
```

```text
TrackId  composer                      TrackId  Name                                    TrackId  Composer
-------  ----------------------------  -------  -------------------------------------  -------  -----------------------------------------
     62  Jerry Cantrell, Layne Staley       63  Desafinado                                   1  Angus Young, Malcolm Young, Brian Johnson
     63  (none)                             64  Garota De Ipanema
     64  (none)                             65  Samba De Uma Nota Só (One Note Samba)
     65  (none)
```

Once you have tested a column, YQL remembers: after `.where(.Composer.is_some())`, the
`Composer` of the remaining rows is a plain `String`. There is deliberately **no "unwrap"** that
says "trust me, it is there". Either you handle the missing case, or you have proven it cannot happen.

A related rule: arithmetic never silently produces NULL either. Dividing by a value that could be
zero gives a `T?` (SQL answers NULL for division by zero), so `a / b` with an unknown `b` has to be
handled like any other nullable. Dividing by a constant like `1000` is fine.

> **In the book:** chapter 7 has the whole story, including `.map`, `.is_not` and where NULLs come from.

### 0.7 Combining tables: joins

Data is split across tables so that nothing is stored twice. The price is that a question often
needs several tables: "the title of each album with the *name* of its artist". `Album` has
`ArtistId` (a number) and `Artist` has the name. A **join** puts rows from two tables side by side
when a condition holds, here when the album's `ArtistId` equals the artist's `ArtistId`.

Take the first three albums and the first three artists:

```text
Album                                              Artist
AlbumId  Title                          ArtistId   ArtistId  Name
-------  -----------------------------  --------   --------  ---------
      1  For Those About To Rock ...           1 ──────────►         1  AC/DC
      2  Balls to the Wall                     2 ──────────►         2  Accept
      3  Restless and Wild                     2 ──────────►         2  Accept
```

Each album is paired with the artist row whose key matches its `ArtistId`. Albums 2 and 3 both
point at Accept, so Accept appears twice. The result is a new, wider table:

```yql
Music.Album.where(.AlbumId <= 3).join(Music.Artist).select(.Album.Title, .Artist.Name as artist)!;
```

```sql
SELECT "Album"."Title", "Artist"."Name" AS "artist" FROM "Album" JOIN "Artist" ON "Album"."ArtistId" = "Artist"."ArtistId" WHERE "Album"."AlbumId" <= 3;
```

```text
Title                                  artist
-------------------------------------  ------
For Those About To Rock We Salute You  AC/DC
Balls to the Wall                      Accept
Restless and Wild                      Accept
```

You did not write the matching condition. `Album.ArtistId` is declared in the database as a
**foreign key** to `Artist`, so `yqlc` uses it (in SQL it is the `ON` part). If there is no
foreign key, or several, or you want a different condition, give one with a lambda:
`.join(Music.Artist, (al, ar) => al.ArtistId == ar.ArtistId)`.

Once a query has two tables, a bare `.Name` is ambiguous (`Track` and `Genre` both have one). Say
which table you mean with `.Table.Column`, as above:

```yql error=E0323
Music.Track.join(Music.Genre).select(.Name)!;
```

```text
error[E0323]: `.Name` is ambiguous in a query over several tables
 --> app.yql:3:38
  |
3 | Music.Track.join(Music.Genre).select(.Name)!;
  |                                      ^^^^^ which table?
  |
  = help: qualify it as `.Table.Col`, or use a lambda: `(t, a) => t.Col`
```

Joins chain: tracks to their album, and the album to its artist:

```yql
Music.Track.where(.TrackId <= 3).join(Music.Album).join(Music.Artist).select(.Track.Name, .Album.Title, .Artist.Name as artist)!;
```

```text
Name                                     Title                                  artist
---------------------------------------  -------------------------------------  ------
For Those About To Rock (We Salute You)  For Those About To Rock We Salute You  AC/DC
Balls to the Wall                        Balls to the Wall                      Accept
Fast As a Shark                          Restless and Wild                      Accept
```

**Inner and left joins.** `.join` is an *inner* join: a row with no partner disappears. Some
Chinook artists, such as Milton Nascimento & Bebeto (id 25) and Azymuth (id 26), have no album.
`.left_join` keeps every row of the *left* table (here, `Artist`) and fills the missing side with NULL:

```yql
Music.Artist.where(.ArtistId >= 25 && .ArtistId <= 28).left_join(Music.Album).select(.Artist.Name, .Album.Title)!;
Music.Artist.where(.ArtistId >= 25 && .ArtistId <= 28).join(Music.Album).select(.Artist.Name, .Album.Title)!;
```

```text
Name                        Title                                     Name          Title
--------------------------  ----------------------------------------  ------------  ----------------------------------------
Milton Nascimento & Bebeto  NULL                                      Gilberto Gil  As Canções de Eu Tu Eles
Azymuth                     NULL                                      Gilberto Gil  Quanta Gente Veio Ver (Live)
Gilberto Gil                As Canções de Eu Tu Eles                  Gilberto Gil  Quanta Gente Veio ver--Bônus De Carnaval
Gilberto Gil                Quanta Gente Veio Ver (Live)
Gilberto Gil                Quanta Gente Veio ver--Bônus De Carnaval
João Gilberto               NULL
```

On the left (`left_join`) the artists without albums are kept, with `NULL` titles; on the right
(`join`) they are gone. Because those titles can be NULL, YQL makes the type of `.Album.Title`
after a `left_join` a `String?`, and the rules of §0.6 apply to it. There are also `right_join`,
`full_join` and `cross_join`; the last one pairs *every* row with every row, which is rarely what
you want, so it is an error unless you allow it on purpose:

```yql error=cross_join
Music.Album.where(.AlbumId < 3).cross_join(Music.Artist).select(.Album.Title, .Artist.Name)!;
```

> **In the book:** chapter 10 covers all of it.

### 0.8 Counting and grouping

So far each result row was one table row. Often you want a *summary*: how many tracks are there,
what is the longest one, how many albums does each artist have? A summary function that combines
many rows into one value is called an **aggregate**. The common ones:

| Aggregate | Result |
|---|---|
| `count()` | the number of rows |
| `sum(x)` | the total of `x` |
| `min(x)`, `max(x)` | the smallest, the largest |
| `avg(x)` | the average |

Used alone, an aggregate summarizes the whole table into **one row**:

```yql
Music.Track.all_rows().select(count() as tracks, sum(.Milliseconds) as total_ms, min(.Milliseconds) as shortest, max(.Milliseconds) as longest)!;
```

```sql
SELECT COUNT(*) AS "tracks", SUM("Track"."Milliseconds") AS "total_ms", MIN("Track"."Milliseconds") AS "shortest", MAX("Track"."Milliseconds") AS "longest" FROM "Track";
```

```text
tracks   total_ms   shortest  longest
------  ----------  --------  -------
  3503  1378778040      1071  5286953
```

**Groups.** What if you want one summary *per album*? `.group_by(key)` sorts the rows into piles,
one pile for each different value of the key, and the aggregates are then computed **for each pile**.
Take the four tracks of albums 2 and 3:

```text
TrackId  AlbumId  Name                  Milliseconds
-------  -------  --------------------  ------------
      2        2  Balls to the Wall           342562     ── group AlbumId = 2
      3        3  Fast As a Shark             230619  ┐
      4        3  Restless and Wild           252051  ├─── group AlbumId = 3
      5        3  Princess of the Dawn        375418  ┘
```

Grouping by `AlbumId` makes two piles, and the output has **one row per pile**. The aggregates
count and add up what is inside each pile:

```yql
Music.Track.where(.AlbumId.is_some() && (.AlbumId == 2 || .AlbumId == 3)).group_by(.AlbumId).select(.AlbumId, count() as tracks, sum(.Milliseconds) as total_ms)!;
```

```sql
SELECT "Track"."AlbumId", COUNT(*) AS "tracks", SUM("Track"."Milliseconds") AS "total_ms" FROM "Track" WHERE ("Track"."AlbumId" IS NOT NULL) AND (("Track"."AlbumId" = 2) OR ("Track"."AlbumId" = 3)) GROUP BY "Track"."AlbumId";
```

```text
AlbumId  tracks  total_ms
-------  ------  --------
      2       1    342562
      3       3    858088
```

(The `.AlbumId.is_some()` is the NULL rule of §0.6: `AlbumId` is nullable, so it is tested before it is compared.)

The rule for a grouped query: each column in `.select` must be either **a key you grouped by** or
**inside an aggregate**. A pile has many `Name`s, so asking for "the Name" of a pile makes no sense,
and YQL rejects it:

```yql error=E0307
Music.Track.all_rows().group_by(.AlbumId).select(.AlbumId, .Name, count() as n)!;
```

```text
error[E0307]: `.Name` is not grouped
 --> app.yql:3:60
  |
3 | Music.Track.all_rows().group_by(.AlbumId).select(.AlbumId, .Name, count() as n)!;
  |                                                            ^^^^^ neither a `.group_by(...)` key nor inside an aggregate
  |
  = note: after `.group_by(...)` each output row is a group
  = help: add it to `.group_by(...)`, or aggregate it, e.g. `max(...)`
```

**Filtering groups.** A `.where` placed *before* `.group_by` removes rows before they are piled.
A `.where` placed *after* the `.select` removes whole piles, and may use the names you gave with `as`.
"Artists with at least ten albums, the most first":

```yql
Music.Album.all_rows().group_by(.ArtistId).select(.ArtistId, count() as albums).where(.albums >= 10).order_by(.albums.desc())!;
```

```sql
SELECT "Album"."ArtistId", COUNT(*) AS "albums" FROM "Album" GROUP BY "Album"."ArtistId" HAVING COUNT(*) >= 10 ORDER BY COUNT(*) DESC;
```

```text
ArtistId  albums
--------  ------
      90      21
      22      14
      58      11
      50      10
     150      10
```

(In SQL, the second kind of filter is called `HAVING`.) Combine grouping with a join to see names instead of ids:

```yql
Music.Album.all_rows().join(Music.Artist).group_by(.Artist.Name).select(.Artist.Name as artist, count() as albums).order_by(.albums.desc(), .artist).limit(3)!;
```

```text
artist        albums
------------  ------
Iron Maiden       21
Led Zeppelin      14
Deep Purple       11
```

> **In the book:** chapter 11, including `count_distinct`, window functions (running totals, ranks) and "top N of each group".

### 0.9 Changing data

Everything so far *read* data. Three methods *change* it. They end in `!` like everything else,
and they follow the same safety rules: a change to a whole table must say so.

**Insert** adds a row. Give a record with the columns you want to set:

```yql
Music.Genre.insert({ Name: "Synthwave" })!;
```

```sql
INSERT INTO "Genre" ("Name") VALUES ('Synthwave');
```

`GenreId` is not given: it is the table's automatic key, and the database picks the next free number
(here 26). Columns that are neither nullable nor automatic must be given, or the compiler complains:

```yql error=E0333
Music.Album.insert({ Title: "Demo" })!;
```

```text
error[E0333]: missing value for `ArtistId`
 --> app.yql:3:20
  |
3 | Music.Album.insert({ Title: "Demo" })!;
  |                    ^^^^^^^^^^^^^^^^^ `Album` requires this column
  |
  = note: these columns are NOT NULL and have no default
```

**Update** changes the columns of the rows that match a `where`. The values may refer to the
row's own columns:

```yql
Music.Genre.where(.GenreId == 26).update({ Name: "Retrowave" })!;
```

```sql
UPDATE "Genre" SET "Name" = 'Retrowave' WHERE "Genre"."GenreId" = 26;
```

**Delete** removes the rows that match:

```yql
Music.Genre.where(.GenreId == 26).delete()!;
```

```sql
DELETE FROM "Genre" WHERE "Genre"."GenreId" = 26;
```

The classic SQL disaster is an `UPDATE` or `DELETE` that forgot its `WHERE`. In YQL it does not
compile:

```yql error=E0304
Music.Genre.update({ Name: "x" })!;
```

```text
error[E0304]: an update without a filter needs `.all_rows()`
 --> app.yql:3:1
  |
3 | Music.Genre.update({ Name: "x" })!;
  | ^^^^^^^^^^^ this updates every row of `Genre`
  |
  = note: reading, updating or deleting a whole table must be explicit
  = help: if you really mean every row, say so
  |
3 | Music.Genre.all_rows().update({ Name: "x" })!;
  |            +++++++++++
  = help: or add a filter
  |
3 | Music.Genre.where(<condition>).update({ Name: "x" })!;
  |            +++++++++++++++++++
```

Running the three statements in order on a copy of Chinook gives these `Genre` rows with an id above 25,
after each step:

```text
after insert        after update          after delete
GenreId  Name       GenreId  Name         GenreId  Name
-------  ---------  -------  ---------    -------  ----
     26  Synthwave       26  Retrowave    (no rows)
```

`yqlc` also reports how many rows a write would touch **before you run it**, when the database is
SQLite. For an update of `GenreId == 25` it prints `info[impact]: this update affects 1 row of
`Genre`` and `1 of 25 rows (4.0%)`. (It counts in the database file as it is when you compile, so for the
genre 26 above, which does not exist yet, it says 0 rows.) Chapter 14 explains how to turn that count into a limit.

Statements that must succeed or fail together go in a **transaction**:

```yql
Music.tx {
    Music.Genre.insert({ GenreId: 40, Name: "New" })!;
    Music.Track.where(.TrackId == 1).update({ GenreId: 40 })!;
}
```

> **In the book:** chapter 14 (writes, `returning`, upserts, transactions, row counts) and chapter 15 (creating and changing tables).

### 0.10 Functions: queries your application can call

A program that runs a query once is a script. An application runs the same query again and again with
different values: "the albums of artist **x**", "the track with id **y**". In YQL that is a
**function**, written with `fn`. Its parameters are named and typed, and the `!` at the end of its
body makes it an **exported** query:

```yql
fn albums_of(artist: i64) = Music.Album.where(.ArtistId == artist).select(.AlbumId, .Title)!;
```

```sql
-- name: albums_of :many
-- params: ?1 artist i64
SELECT "Album"."AlbumId", "Album"."Title" FROM "Album"
  WHERE "Album"."ArtistId" = CASE WHEN typeof(?1) = 'integer' THEN ?1 ELSE json_extract('{}', 'yqlc: parameter artist is not a valid i64') END;
```

The comment lines are a header that a tool or your application can read: the query's **name**,
whether it returns `:many` rows (`:one` for at most one, `:exec` for a write), and its parameters.
`?1` is a **placeholder**: the application hands the real value to the database
separately from the SQL text. This is how SQL injection is avoided: the value is *never* pasted into
the query text. (The wrapping `CASE … END` is a check that the application really passed an integer.) With `-o out/`
yqlc also writes a JSON file, the **manifest**, that lists every exported query with the types of its parameters
and result columns, so that code can be generated from it.

Running it with `artist` set to 1 gives the albums of AC/DC:

```text
AlbumId  Title
-------  -------------------------------------
      1  For Those About To Rock We Salute You
      4  Let There Be Rock
```

A function that returns a single row says so with `-> T?` (a row, or nothing); a function that
changes data returns the number of rows it changed:

```yql
fn track_by_id(id: i64) -> Track? = Music.Track.where(.TrackId == id).all_cols().first()!;
fn rename_genre(id: i64, name: String<120>) = Music.Genre.where(.GenreId == id).update({ Name: name })!;
```

A function **without** the `!` is a *template*: it is not exported, it is pasted into the queries
that call it, which makes it a way of avoiding repetition:

```yql
fn longer_than(ms: i64) = Music.Track.where(.Milliseconds > ms);
fn long_track_names(ms: i64) = longer_than(ms).select(.Name, .Milliseconds).order_by(.Milliseconds)!;
longer_than(5000000).select(.Name)!;
```

An exported function cannot be called from another one (it is a finished statement, not a piece
of a query), which is the error you get for trying:

```yql error=E0326
fn f(id: i64) = Music.Track.where(.TrackId == id).select(.Name)!;
f(1)!;
```

> **In the book:** chapter 12 (naming pieces of queries with `alias` and `let`) and chapter 13 (functions, parameters, return types, the manifest).

### 0.11 Reading an error

Every diagnostic has the same layout, and you have seen it all through this chapter:

```text
error[E0302]: `String<220>?` may be NULL and cannot be used in a comparison    <- the code and the message
 --> app.yql:3:19                                                              <- file, line, column
  |
3 | Music.Track.where(.Composer == "AC/DC").select(.Name)!;                    <- your source
  |                   ^^^^^^^^^ this is `String<220>?`                         <- the exact spot
  |
  = note: NULL never compares equal to anything in SQL, ...                    <- why
  = help: provide a default for NULL                                           <- what to do
```

The code (`E0302`) can be given to `yqlc explain E0302` for a longer explanation with examples.
Some messages are **lints** instead of errors; they carry a name (`cross_join`) instead of a
number, and describe code that is legal but suspicious. Lints that you really mean can be turned off for one item, with a
reason that is recorded: `#allow(cross_join, "both tables have a handful of rows")`. `yqlc fix FILE`
applies the suggested fixes that are safe by itself. The compiler reports *all* the errors in a file in one run, so you
can fix several at once, and writes no SQL until there are none left.

> **In the book:** chapter 16 and Appendix C (every error code).

### 0.12 Where to go next

You can now read and write most everyday queries. A suggested path:

1. Chapter 2, a one-page tour, to see the rest of what exists.
2. Chapters 5 to 8 (literals, types, NULL, expressions) fill in everything about values: text
   functions, dates, `if`/`match`.
3. Chapter 9 (more on queries: subqueries, `union`), chapters 10 and 11 (joins and grouping in full).
4. Chapters 12 and 13 to organize larger programs, chapter 14 for writes.
5. Appendix F is the **reference of every function and method**, in one place, with an example for each.
6. Chapter 19 is a cookbook of complete, realistic programs, and the `examples/` folder of the
   repository holds working programs for you to read and run.

A short glossary of the words of this chapter:

| Word | Meaning |
|---|---|
| database | the program and file that stores your tables |
| table, row, column | a grid of data, one record, one property of the records |
| key | a column whose value names one row |
| foreign key | a column that holds another table's key |
| type | the kind of value a column holds (`i64`, `String`, `Decimal`, …) |
| NULL, `T?` | the missing value, and a type that may hold it |
| query | a question asked of the database |
| SQL | the language databases understand |
| YQL | the language this book teaches; compiles to SQL |
| compile | check a program and translate it, before anything runs |
| fire (`!`) | run a statement |
| aggregate | a function that summarizes many rows (`count`, `sum`, …) |
| join | pair rows of two tables by a condition |
| group | the rows that share a value of the `group_by` key |
| function (`fn`) | a named query with parameters |
| manifest | the JSON file that describes the exported queries |

---

## 1. Getting Started

This chapter installs the compiler and runs a first program. (New to databases? Chapter 0 comes
first, and explains the words used here.)

### 1.1 Building the compiler

yqlc is written in Rust. From the repository root:

```text
$ cargo build --release
$ ./target/release/yqlc --version
yqlc 0.1.0
```

To have `yqlc` on your `PATH`, install it into `~/.cargo/bin` instead:

```text
$ cargo install --path .
```

### 1.2 Your first program

Create `hello.yql` next to the `test_db` folder:

```text
#Music = sqlite("test_db/Chinook_Sqlite.sqlite");

Music.Genre.all_rows().all_cols()!;
```

and compile it:

```text
$ yqlc -c hello.yql
-- Generated by yqlc 0.1.0 from hello.yql. Do not edit.
-- database: Music (sqlite)

-- statement 1
SELECT "Genre"."GenreId",
  CASE WHEN "Genre"."Name" IS NULL OR (typeof("Genre"."Name") = 'text' AND instr(CAST("Genre"."Name" AS BLOB), x'00') = 0
                                       AND length("Genre"."Name") <= 120)
       THEN "Genre"."Name" ELSE json_extract('{}', 'yqlc: Genre.Name holds a value that is not String<120>') END AS "Name"
  FROM "Genre";
```

There are three parts:

- `#Music = sqlite("…");` declares a **database** called `Music`. yqlc opens the file (read-only)
  and reads its schema, so every later use of `Music` is type-checked against the real tables.
- `Music.Genre` is a **table**. `.all_rows()` and `.all_cols()` are **safety markers** that say
  "yes, I really mean every row and every column" (chapter 4).
- `!` **fires** the query. Until it is fired, a query is just a value (§3.5).

The `CASE … END` around `Name` is a **runtime check**. Chinook declares `Name` as
`NVARCHAR(120)`, so its type is a `String<120>?`, but SQLite does not enforce declared types: the
column could hold a longer text, or a number. yqlc checks each value as the query reads it, and
the query fails rather than return a value that does not match its type (§18.5). `GenreId` needs
no check, because it is the table's `INTEGER PRIMARY KEY` and always an integer.

Without `-o`, the SQL goes to standard output and the diagnostics to standard error. With
`-o out/`, yqlc writes one `.sql` file per database plus a `.json` manifest that describes the
exported queries (§17.4).

### 1.3 Running the result

The output is plain SQL, so any SQLite client can run it:

```text
$ yqlc -c hello.yql -o hello.sql
$ sqlite3 test_db/Chinook_Sqlite.sqlite < hello.sql
1|Rock
2|Jazz
…
```

Most real programs export **named, parameterized queries** instead of fixed statements (§13.2).
Those come with `-- name:` headers and a manifest that a code generator or a small loader in your
application can use.

### 1.4 Starting from your own database

`yqlc connect` writes a starter program for an existing SQLite file: the database directive, one
example query, and a comment that lists every table with its YQL column types (§17.1):

```text
$ yqlc connect sqlite app.db -o app.yql
```

### 1.5 Editor support

The repository has a VS Code extension and a Neovim plugin in `editors/`. Both highlight YQL and
start the language server, `yqlc lsp`, which shows the compiler's errors as you type, applies
quick fixes, completes tables, columns and methods, and shows types on hover. See
`editors/README.md` for installation. If the editor can't find `yqlc`, set the full path to the
binary (`yql.serverPath` in VS Code, `cmd` in Neovim).

---

## 2. A Tour of YQL

This chapter gives a quick look at most of the language. Later chapters cover each part in detail.

Filter rows, choose columns:

```yql
Music.Track.where(.Milliseconds > 300000).select(.Name, .Milliseconds)!;
```

```sql
SELECT "Track"."Name", "Track"."Milliseconds" FROM "Track" WHERE "Track"."Milliseconds" > 300000;
```

`.Name` means "the column `Name` of the current row". Columns are only available inside query
methods, where there is a row.

Sort and limit:

```yql
Music.Track.all_rows().order_by(.Composer, .Name.desc()).limit(10).select(.Name, .Composer)!;
```

```sql
SELECT "Track"."Name", "Track"."Composer" FROM "Track"
  ORDER BY "Track"."Composer" NULLS LAST, "Track"."Name" DESC LIMIT 10;
```

Handle missing values explicitly. `Composer` may be NULL, so YQL makes you choose a default:

```yql
Music.Track.where((.Composer ?? "") == "AC/DC").select(.Name)!;
```

Join tables. The join condition comes from the foreign key:

```yql
Music.Track.join(Music.Album).where(.Album.AlbumId == 1).select(.Track.Name, .Album.Title as album)!;
```

```sql
SELECT "Track"."Name", "Album"."Title" AS "album" FROM "Track"
  JOIN "Album" ON "Track"."AlbumId" = "Album"."AlbumId" WHERE "Album"."AlbumId" = 1;
```

Group and aggregate:

```yql
Music.Track.all_rows().group_by(.AlbumId).select(.AlbumId, count() as tracks).where(.tracks > 20)!;
```

```sql
SELECT "Track"."AlbumId", COUNT(*) AS "tracks" FROM "Track" GROUP BY "Track"."AlbumId" HAVING COUNT(*) > 20;
```

Export a parameterized query for your application:

```yql
--- Look up one track.
fn track_by_id(id: i64) -> Track? = Music.Track.where(.TrackId == id).all_cols().first()!;
```

```sql
-- name: track_by_id :one
-- params: ?1 id i64
SELECT "Track"."TrackId", "Track"."Name", … FROM "Track"
  WHERE "Track"."TrackId" = CASE WHEN typeof(?1) = 'integer' THEN ?1 ELSE json_extract('{}', 'yqlc: parameter id is not a valid i64') END
  LIMIT 1;
```

The parameter becomes the placeholder `?1`, wrapped in a check: if the application binds
something that is not an integer, the statement fails instead of quietly matching nothing (§18.5).

Change data, with the same checks:

```yql
Music.Genre.insert({ Name: "Synthwave" })!;
Music.Track.where(.TrackId == 5).update({ Milliseconds: .Milliseconds + 1000 })!;
```

And let the compiler catch mistakes:

```yql error=E0304
Music.Track.select(.Name)!;
```

```text
error[E0304]: a query without a filter needs `.all_rows()`
 --> app.yql:3:1
  |
3 | Music.Track.select(.Name)!;
  | ^^^^^^^^^^^ this reads every row of `Track`
  |
  = note: reading, updating or deleting a whole table must be explicit
  = help: if you really mean every row, say so
  |
3 | Music.Track.all_rows().select(.Name)!;
  |            +++++++++++
  = help: or add a filter
  |
3 | Music.Track.where(<condition>).select(.Name)!;
  |            +++++++++++++++++++
```

---

## 3. Programs and Statements

### 3.1 Source files

A YQL program is a UTF-8 text file, usually with the extension `.yql`. A file is a sequence of
**items**. Most items end with `;`; a transaction and a function with a block body end with `}`.

| Item | Example | Purpose |
|---|---|---|
| database directive | `#Music = sqlite("chinook.sqlite");` | declares a database (§3.4) |
| lint attribute | `#deny(float_equality);` | changes how strict a lint is (§16.4) |
| threshold | `#warn rows > 1000;` | limits how many rows a write may touch (§14.8) |
| impact switch | `#impact off;` | turns row counting on or off (§14.8) |
| alias | `alias long = .Milliseconds > 300000;` | names an expression or query (chapter 12) |
| let | `let long = Music.Track.where(…);` | names a query (§12.1) |
| function | `fn f(x: i64) = …;` | a reusable or exported query (chapter 13) |
| type | `type Pair = { Name: String<200>, n: i64 };` | names a row shape (§13.7) |
| import | `use "./lib/common.yql";` | uses the definitions of another file (§3.6) |
| fired statement | `Music.Genre.all_rows().all_cols()!;` | produces one SQL statement |
| transaction | `Music.tx { …! ; …! ; }` | runs statements as one unit (§14.7) |

Several items may share a line, and one item may span many lines. Whitespace is insignificant.

### 3.2 Top to bottom

Items are processed **top to bottom**, and a name must be defined before it is used:

```yql error=E0203
Music.Track.where(.TrackId == first).select(.Name)!;
alias first = 1;
```

This rule is deliberate. It makes recursion impossible, so every program compiles in finite time,
and it means a file can be read like a script: nothing below a line can change what that line means.

Names are **case-sensitive**: `Music`, `music` and `MUSIC` are three different names. Table and
column names must match the database exactly, too (§6.2). Identifiers may contain letters, digits
and `_`, and must not start with a digit.

### 3.3 Comments

```text
-- a line comment
/* a block comment /* that may nest */ */
--- a doc comment, attached to the next fn
```

A doc comment starts with exactly three dashes. All doc comment lines between the previous item and
a `fn` are joined and become that function's documentation in the manifest (§17.4). Doc comments
anywhere else are ignored. Because block comments nest, every `/*` needs its own `*/` (E0005).

### 3.4 Databases

```text
#Music = sqlite("test_db/Chinook_Sqlite.sqlite");
```

The name before `=` is yours to choose. A file can declare several databases, but one query
always runs on one database (E0204). The path is **relative to the `.yql` file**, not to the
current directory. The file is opened read-only and is never created or modified; a missing file
is E0501.

At compile time yqlc reads every table's (and view's) columns, types, nullability, defaults,
primary key, unique constraints, foreign keys and indexes. That information is what makes every
check in this book possible. Tables are then reached as `Music.Track`, `Music.Album`, and so on.

This book uses `sqlite(…)`. `postgres(…)` compiles queries too (Appendix E says how, and what is
still missing there). `mysql(…)` and `tsql(…)` are part of the design and report E0110; any other
dialect name is E0207.

A database that is declared but never used raises the `unused_db` lint.

### 3.5 Firing

A query is a **value** that describes rows. It produces SQL only when it is **fired** with a
postfix `!`, the same way `()` calls a function in other languages:

```yql
Music.Genre.where(.GenreId == 1).select(.Name)!;
```

Each fired statement becomes one SQL statement, in source order. A query that is never fired is
almost certainly a mistake, so YQL rejects it:

```yql error=E0105
Music.Genre.where(.GenreId == 1).select(.Name);
```

```text
error[E0105]: this query is never run
 --> app.yql:9:1
  |
9 | Music.Genre.where(.GenreId == 1).select(.Name);
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ a query does nothing until it is fired
  |
  = help: fire it with `!`
  |
9 | Music.Genre.where(.GenreId == 1).select(.Name)!;
  |                                               +
```

`!` may only appear in three places: at the end of a top-level statement, at the end of a
function body (which makes the function an exported query, §13.2), and at the end of a statement
inside a transaction. Anywhere else it is E0102. In particular, an alias cannot be fired (fire it
where it is used), a query passed as an argument is not fired, and a statement is fired once:

```yql error=E0102
alias genres = Music.Genre.all_rows().select(.Name)!;
```

Only queries can be fired. Firing a plain value such as `1!;` is E0312, and a statement that is
just a value (`1;`) is E0105, because it would do nothing.

The prefix `!x` (logical not) and the operator `!=` keep their usual meanings. The firing `!` is
always the last thing before the `;`.

### 3.6 Several files: `use`

As a program grows, definitions that several programs share can move into a file of their own.
`use` reads such a file and makes its definitions available, as if they were written where the
`use` is:

```text
-- lib/catalog.yql
#Music = sqlite("../test_db/Chinook_Sqlite.sqlite");

alias long = .Milliseconds > 300000;

fn by_artist(q: Query<Album>, artist: i64) -> Query<Album> = q.where(.ArtistId == artist);

--- Number of tracks of an album.
fn album_size(album: i64) -> i64 = Music.Track.where((.AlbumId ?? 0) == album).select(count() as n)!;
```

```text
-- report.yql
use "./lib/catalog.yql";

by_artist(Music.Album, 1).order_by(.Title).select(.Title)!;
Music.Track.where(long && .TrackId < 20).select(.Name)!;
```

- The path is relative to the file that contains the `use`, and a `sqlite(…)` path inside the
  imported file is relative to *that* file. Here `report.yql` sits next to `test_db/` and
  `lib/catalog.yql` one level below.
- An imported file may only **define** things: databases, aliases, `let`s, types and functions,
  with their item attributes (`#allow(lint, "reason")` before a definition). Anything that would
  run or apply in every program that imports it is E0210: fired statements, transactions,
  `let view` / `let temp`, thresholds, `#impact`, `#pedantic` and file-wide attributes.
- Exported functions of an imported file are exported by the importer, so `report.yql` above also
  produces `album_size`.
- A file is read once, however often it is imported. Files cannot import each other in a cycle
  (E0209), a file that cannot be read is E0209 too, and a name defined in two files is E0205 like
  any other duplicate.
- A library usually defines more than one program needs, so imported definitions are never
  reported as unused.

Errors in an imported file point into that file (`--> lib/catalog.yql:4:25`), together with the
place in your program that used the definition. Editors (§1.5) and `yqlc fix` (§16.2) work on one
file at a time, so they show such errors on the `use` line, and do not apply fixes to the other
file.

`examples/43_modules.yql` and `examples/lib/catalog.yql` are a complete pair.

**Importing under a name.** `use "path" as lib;` imports the same definitions, but gives each of
them a name that starts with `lib.`: the library's `long` is `lib.long`, its database `lib.Music`,
its functions `lib.by_artist(…)`, its types `lib.TrackLine`. Your own file may then use the same
names for its own things without a clash, and a reader sees where each one comes from:

```text
-- report.yql
use "./lib/catalog.yql" as cat;

alias long = .Milliseconds > 600000;   -- this file's own `long`

cat.by_artist(cat.Music.Album, 1).order_by(.Title).select(.Title)!;
cat.Music.Track.where(cat.long && long).select(.Name)!;
```

- Inside the imported file nothing changes: it uses its own names without the prefix.
- A file imported as `lib` that itself imports a file as `inner` makes that file's definitions
  `lib.inner.name`.
- Its exported functions are exported as `lib_name` (`cat_album_size` here), since a `.` cannot be
  part of the name an application calls. Two exported functions that end up with the same name
  are E0205.
- The name may not be a name the importing file defines (E0205), and a lambda parameter of the same
  name hides it.
- A namespace belongs to the file that writes it. Two files of a program may each import a
  different library as `lib`; each sees its own. (A plain `use` of a file brings that file's
  namespaces along, as if its text were written there.)
- Transactions and triggers work on the namespace's databases too: `cat.Music.tx { … }`,
  `let trigger t = cat.Music.Track.after_insert()…`.
- A file may be imported under several names, and with and without one: each import gets its own
  copy of the definitions.
- Two declarations of the same database (the same file) are one database, whatever their names:
  `cat.Music` and your own `Music` may be mixed in one query, and produce one output file.
- Editors (§1.5) read the imported files too: `cat.` completes what the library defines, and
  `cat.Music.` its tables.

---

## 4. Safety Markers

Two kinds of query are so often written by accident that YQL won't run them unless you say
so: queries over **every row**, and queries returning **every column**. The reason is that the
database does exactly what it is told. A forgotten filter on a `delete` empties a table, and on a
`select` it reads millions of rows into your program. The markers make you write down, in the
code, that you meant it, and the compiler checks that the claim is true (§4.3).

### 4.1 `.all_rows()`

A query without `.where(...)` reads, updates or deletes the whole table. YQL requires you to
acknowledge that by calling `.all_rows()` directly on the table:

```yql
Music.Genre.all_rows().select(.Name)!;
```

```yql error=E0304
Music.Genre.select(.Name)!;
```

The marker belongs on the table, before any other method, because it describes the source
(E0309 otherwise):

```yql error=E0309
Music.Genre.select(.Name).all_rows()!;
```

`.limit(...)` and `.first()` do not count as filters. A limited query still looks at every row to
decide which ones to keep, and on a write it would still be a full-table operation:

```yql error=E0304
Music.Track.limit(5).select(.Name)!;
```

```yql
Music.Track.all_rows().limit(5).select(.Name)!;
```

The same rule applies to `.update(...)` and `.delete()` (chapter 14), where it matters most, and to
`.drop()` and `.truncate()` (chapter 15).

### 4.2 `.all_cols()`

A query without `.select(...)` returns every column, a `SELECT *`. That's a common source of
over-fetching and of code that breaks silently when the schema changes. Write it explicitly:

```yql
Music.Genre.where(.GenreId == 1).all_cols()!;
```

```yql error=E0305
Music.Genre.where(.GenreId == 1)!;
```

YQL then emits an explicit column list, in schema order, never `*`, so the result always has
exactly the columns that were type-checked. `.all_cols()` may come anywhere after the filters, like
`.select(...)`. It is an error on a grouped query (E0307) and on a join where two tables share a
column name (E0315), because the result would be ambiguous.

### 4.3 Markers must mean something

A marker that acknowledges nothing is also an error. `.all_rows()` together with `.where(...)`
is contradictory, and so is `.all_cols()` together with `.select(...)`:

```yql error=E0306
Music.Genre.all_rows().where(.GenreId == 1).select(.Name)!;
```

```yql error=E0306
Music.Genre.where(.GenreId == 1).select(.Name).all_cols()!;
```

Why make a harmless extra marker an error? Because markers are only useful if every one of them
carries information. If `.all_rows()` could appear anywhere, a reviewer could no longer trust it
as a signal that a statement really touches every row.

The markers are checked on the **final** statement, after aliases and functions are inlined. A
template that adds a `.where(...)` therefore makes the caller's `.all_rows()` redundant (§13.1).

### 4.4 Filters must filter

A `.where(...)` that is true for every row would quietly bypass `.all_rows()`. YQL rejects
conditions that don't depend on the row at all (E0320) and conditions it can prove are always
true (E0321):

```yql error=E0320
Music.Track.where(true).select(.Name)!;
```

```yql error=E0321
Music.Track.where(.TrackId == .TrackId).select(.Name)!;
```

```yql error=E0321
Music.Track.where(.TrackId > 5 || !(.TrackId > 5)).select(.Name)!;
```

The proof is deliberately simple. It folds constants and recognizes `x == x`, `a || !a`,
`.contains("")`, `.starts_with("")` and `.ends_with("")`. It does not do arithmetic, so
`.TrackId + 0 == .TrackId` is not detected. The opposite case, a condition that can never be
true (such as `.TrackId == 1 && false`), is legal but raises the `contradiction` lint.

---

## 5. Literals

A literal is a value written directly in the source. YQL checks every literal at compile time, so
an invalid date or an out-of-range number never reaches the database.

### 5.1 Numbers

| Literal | Type | Notes |
|---|---|---|
| `18` | `i64` | an integer without suffix is `i64` |
| `18i64` | `i64` | explicit |
| `18i32` | `i32` | |
| `1.5` | `f64` | a number with a fraction is `f64` |
| `2f64` | `f64` | an integer written as a float |
| `0.99d`, `18d` | `Decimal` | exact decimal |

```yql
Music.Track.where(.TrackId == 1).select(18i32 as a, 1.5 as b, 2f64 as c, 0.99d as d, -5 as e)!;
```

```sql
SELECT 18 AS "a", 1.5 AS "b", 2.0 AS "c", 0.99 AS "d", -5 AS "e" FROM "Track" WHERE "Track"."TrackId" = 1;
```

The rules are strict on purpose:

- An integer must fit its type: `i32` holds −2147483648 ..= 2147483647 and `i64` holds
  −9223372036854775808 ..= 9223372036854775807. A literal outside the range is E0313, never a
  silent wrap-around. A minus sign directly in front of a literal is part of it, so
  `-2147483648i32` is fine.
- A fraction can't have an integer suffix: `1.5i32` is E0313.
- The only suffixes are `i32`, `i64`, `f64` and `d`. Exponents (`1e10`) and digit separators
  (`1_000`) are not supported (E0003).
- A number starts with a digit, so `.5` is not a number (write `0.5`), and `1.` is `1` followed by
  a `.`.

```yql error=E0313
Music.Track.where(.TrackId == 1).select(2147483648i32 as too_big)!;
```

```yql error=E0003
Music.Track.where(.TrackId == 1).select(1e10 as big)!;
```

### 5.2 Strings

Strings use double or single quotes; there is no difference between them. The escapes are `\n`
`\r` `\t` `\0` `\\` `\"` and `\'`. Any other backslash sequence is E0004, so a literal backslash is
always written `\\`.

```yql
Music.Track.where(.TrackId == 1).select('single' as a, "it's \"quoted\"" as b)!;
```

```sql
SELECT 'single' AS "a", 'it''s "quoted"' AS "b" FROM "Track" WHERE "Track"."TrackId" = 1;
```

A string literal has the type `String<N>`, where `N` is its length in characters (not bytes):
`"héllo"` is a `String<5>`. Strings cannot contain a NUL character (`\0` is E0313), because many
databases and drivers would cut the string there. In the output, every string is quoted and its
quotes are doubled, so a literal can never end the SQL string early.

### 5.3 Booleans and `null`

`true` and `false` have the type `bool` (SQLite stores them as `1` and `0`). `null` has no type of
its own: it is only allowed where a nullable value is expected, such as a nullable column in an
insert or a `T?` argument (chapter 7). Anywhere else it is E0302.

### 5.4 Dates and times

| Literal | Type | Format |
|---|---|---|
| `date"2009-01-31"` | `Date` | `YYYY-MM-DD` |
| `time"13:05:00"`, `time"13:05:00.250"` | `Time` | `HH:MM:SS`, optional fraction of 1 to 3 digits |
| `datetime"2009-01-31T13:05:00"` | `DateTime` | a date, `T` or a space, and a time |

Dates must exist in the calendar: `date"2023-02-29"` is E0006, `date"2024-02-29"` is fine. Hours go
from `00` to `23`, so `time"24:00:00"` is rejected too, and every part needs both digits.

```yql error=E0006
Music.Track.where(.TrackId == 1).select(date"2023-02-29" as d)!;
```

Times and date-times are **normalized** to SQLite's text format, so that equal instants compare
equal as text. The `T` becomes a space, and a fraction is written with exactly three digits, or
left out when it is zero (more precision than milliseconds is E0006):

```yql
Music.Track.where(.TrackId == 1).select(time"13:05:00.5" as t, datetime"2009-01-31T13:05:00.000" as dt)!;
```

```sql
SELECT '13:05:00.500' AS "t", '2009-01-31 13:05:00' AS "dt" FROM "Track" WHERE "Track"."TrackId" = 1;
```

### 5.5 UUIDs and bytes

`uuid"0f8fad5b-d9cb-469f-a165-70867728950e"` is a `Uuid`. It must have the 8-4-4-4-12 layout of hex
digits (E0006 otherwise). It is emitted as text, exactly as written.

`b"raw\n"` is a `Bytes` value. Its content is the UTF-8 encoding of the string, with the same
escapes as strings, and unlike strings it may contain `\0`. It is emitted as a hex blob literal:

```yql
Music.Track.where(.TrackId == 1).select(b"raw\n" as blob)!;
```

```sql
SELECT X'7261770A' AS "blob" FROM "Track" WHERE "Track"."TrackId" = 1;
```

There is no literal for `Json`.

---

## 6. Types

### 6.1 The types

A **type** says what kind of value something is: a whole number, a piece of text, a date. YQL
checks types before anything runs, so that `"5" + 1` or a price compared with a name is
an error you see now, not a wrong answer you find later.

| Type | Meaning |
|---|---|
| `i32`, `i64` | 32- and 64-bit integers |
| `f64` | 64-bit floating point |
| `Decimal` | exact decimal (money) |
| `bool` | truth value |
| `String<N>` | text of at most `N` characters |
| `String` | text of any length |
| `Date`, `Time`, `DateTime` | calendar values |
| `Bytes` | binary data |
| `Uuid` | UUID |
| `Json` | JSON document |
| `T?` | `T` or NULL (chapter 7) |
| `Query<T>` | a query over table `T`, for function parameters (§13.1) |
| `X` (declared with `type X = { … };`) | a named row shape, used as `Query<X>` and in return types (§13.7) |

Types are written the same way everywhere they appear: in function parameters, in return
annotations, and in diagnostics.

### 6.2 Column types come from the database

yqlc maps each column's declared SQL type to a YQL type. On SQLite:

| Declared type | YQL type |
|---|---|
| `INTEGER`, `INT`, `BIGINT`, `SMALLINT`, `TINYINT`, `MEDIUMINT`, `INT2`, `INT4`, `INT8`, `UNSIGNED BIG INT` | `i64` (SQLite stores every integer in 64 bits) |
| `REAL`, `DOUBLE`, `DOUBLE PRECISION`, `FLOAT` | `f64` |
| `NUMERIC`, `DECIMAL` (with or without precision) | `Decimal` |
| `VARCHAR(N)`, `NVARCHAR(N)`, `CHAR(N)`, `NCHAR(N)`, `CHARACTER(N)` | `String<N>` (without `(N)`: `String`) |
| `TEXT`, `CLOB` | `String` |
| `DATE` / `TIME` / `DATETIME`, `TIMESTAMP` | `Date` / `Time` / `DateTime` |
| `BLOB` | `Bytes` |
| `BOOLEAN`, `BOOL` | `bool` |
| `UUID` | `Uuid` |
| `JSON` | `Json` |

Letter case and spacing in the declaration don't matter. A column without `NOT NULL` gets a `?`.
In Chinook, `Track.Name` is `NVARCHAR(200) NOT NULL`, so `.Name` is a `String<200>`, and
`Track.Composer` is `NVARCHAR(220)`, so `.Composer` is a `String<220>?`.

A column whose type has no YQL equivalent (for example `GEOMETRY`, or no declared type at all)
can't be used (E0502). It doesn't stop you from using the rest of the table, but `.all_cols()` on
that table is an error, because it would include the column.

Columns of a **view** are always nullable: SQLite does not record `NOT NULL` for them.

A declared type is only a promise on SQLite: an `NVARCHAR(200)` column will store a 300-character
string, or a number, without complaint. YQL keeps the promise for you. A column whose type the
database enforces (a STRICT table, or the CHECK constraints that `create table` writes, §15.1) is
read as it is; any other column is checked as the statement reads it, and a value that does not
fit its type makes the statement fail (§18.5).

### 6.3 No implicit conversions

YQL never converts between types behind your back, not even from `i64` to `f64` or from `i32` to
`i64`:

```yql error=E0301
Music.Track.where(.UnitPrice > 0.99).select(.Name)!;
```

```text
error[E0301]: mismatched types: `Decimal` > `f64`
 --> app.yql:5:32
  |
5 | Music.Track.where(.UnitPrice > 0.99).select(.Name)!;
  |                                ^^^^ this is `f64`
  |                   ---------- this is `Decimal`
  |
  = note: YQL never converts types implicitly
  = help: write the literal as `0.99d`
  |
5 | Music.Track.where(.UnitPrice > 0.99d).select(.Name)!;
  |                                ~~~~~
```

`UnitPrice` is a `Decimal`, so the literal must be one too:

```yql
Music.Track.where(.UnitPrice > 0.99d).select(.Name)!;
```

Why so strict? Because implicit conversions are where databases disagree. `'1' = 1`, integer
division, and comparisons between money and floating point all behave differently from one
database to the next. With no conversions, a YQL comparison means the same thing everywhere.

The only flexibility is in string lengths: `String<N>` and `String<M>` can be compared and
combined freely, whatever `N` and `M` are (§6.5).

### 6.4 Conversions

To convert a value, call the **type as a function**. `as` is not a cast in YQL; it only names
output columns.

| Conversion | Allowed from | SQL |
|---|---|---|
| `f64(x)` | `i32`, `i64`, `Decimal` | `CAST(x AS REAL)` |
| `i64(x)` | `i32`, `f64`, `Decimal`, `bool` (0 or 1) | `CAST(x AS INTEGER)`, which truncates toward zero; from `f64` / `Decimal`, a value outside the `i64` range fails the statement |
| `i32(x)` | `i64`, `f64`, `Decimal`, `bool` (0 or 1) | `CAST(x AS INTEGER)`; a value outside the `i32` range fails the statement |
| `Decimal(x)` | `i32`, `i64`, `f64` | `CAST(x AS NUMERIC)` |
| `String(x)` | every type except `bool` and `Bytes` | `CAST(x AS TEXT)`, an unbounded `String` |
| `bool(x)` | `i32`, `i64` (0 is false, anything else true) | `(x <> 0)` |
| `Bytes(x)` | `String` (its UTF-8 bytes) | `CAST(x AS BLOB)` |
| `Uuid(x)` | `String` (gives `Uuid?`, lowercased) | `CASE WHEN lower(x) GLOB '<8-4-4-4-12 hex>' THEN lower(x) END` |
| `Json(x)` | `String` (gives `Json?`) | `CASE WHEN json_valid(x) THEN x END` |
| `Date(x)` | `DateTime` (the day), `String` (gives `Date?`) | `date(x)` |
| `DateTime(x)` | `Date` (midnight), `String` (gives `DateTime?`) | `datetime(x)` |
| `Time(x)` | `DateTime` (the time of day), `String` (gives `Time?`) | `time(x)` |

```yql
Music.Track.where(.TrackId == 1).select(f64(.Milliseconds) / 1000.0 as seconds, i64(.UnitPrice) as whole)!;
```

```sql
SELECT CAST("Track"."Milliseconds" AS REAL) / 1000.0 AS "seconds",
  CASE WHEN ("Track"."UnitPrice" >= -9223372036854775808.0 AND "Track"."UnitPrice" < 9223372036854775808.0)
    THEN CAST("Track"."UnitPrice" AS INTEGER)
    ELSE json_extract('{}', 'yqlc: a number outside the range of i64') END AS "whole"
  FROM "Track" WHERE "Track"."TrackId" = 1;
```

A conversion keeps nullability: `f64(.Bytes)` is an `f64?`. Some conversions are refused because
the database can't do them safely:

- **Text to a number** (`i64(s)`, `f64(s)`, `Decimal(s)`) is allowed, but the result is nullable:
  text that is not written like a number is NULL, not `0` as SQLite's own `CAST` would make it.
  "Written like a number" means JSON number syntax with optional spaces around it: `-12`, `1.5`,
  `2e3`; not `+5`, `012`, `0x1F`, `1.`, `12abc` or an empty text. `i64` also needs an integer that
  fits (`"1.5"` and `"9223372036854775808"` are NULL). A literal is converted by the compiler:
  `i64("12")` is the `i64` 12, and `i64("12a")` is E0313.
- **Narrowing to `i32`** (`i32(x)`) is allowed, but SQLite has no 32-bit integers, so the result
  is checked when the statement runs: a value outside the `i32` range fails it with
  `yqlc: a number outside the range of i32` (§18.5).
- **Converting to the type a value already has** (`i64(.Milliseconds)`, or `String(.Name)` on any
  string) is E0319. A conversion that does nothing is a sign of a misunderstanding.
- **Text to a date or time, a UUID or JSON** is allowed, but text that isn't one becomes NULL, so
  `Date("2024-05-06")` is a `Date?` and `Uuid(s)` a `Uuid?`, to be handled like any nullable value
  (chapter 7).
- **Bytes to text** is refused: bytes need not be valid text. So is `bool` to text; write the text
  you want with `if`.

```yql
Music.Track.where(.TrackId == 1).select(i64(String(.TrackId) ++ "0") as n, i64("12") as twelve)!;
```

```yql error=E0313
Music.Track.where(.TrackId == 1).select(i64("12a") as n)!;
```

### 6.5 String lengths

`String<N>` carries its maximum length through every operation:

| Expression | Type |
|---|---|
| `"abc"` | `String<3>` |
| `a ++ b` with `String<N>` and `String<M>` | `String<N+M>` |
| `a ++ b` where either is unbounded | `String` |
| `.lower()`, `.upper()`, `.trim()` | unchanged |
| `.truncate(n)` on `String<N>` | `String<min(N, n)>` |
| `.truncate(n)` on `String` | `String<n>` |
| `a ?? b` with `String<N>` and `String<M>` | `String<max(N, M)>` |
| `String(x)` | `String` |

Lengths don't matter when comparing strings, only when **storing** them. A `String<N>` fits into a
column of `String<M>` when `N <= M`, and anything fits into an unbounded `String`. An unbounded
`String` never fits a bounded column: it needs `.truncate(n)` (E0303, §14.3). A `String<N>`
parameter of an exported function is checked when the statement runs, so a longer argument makes
it fail (§13.2), and its length is recorded in the manifest as well (§17.4).

### 6.6 Enums

Many text columns hold one of a few values: a status, a kind, a level. An **enum** type says so:

```yql
type Status = enum("open", "closed", "on hold");

Music.create table Ticket {
    id: i64 @pk @auto,
    status: Status = "open",
    title: String<80>,
}!;
```

```sql
"status" TEXT NOT NULL DEFAULT 'open' CHECK ("status" IN ('closed', 'on hold', 'open'))
```

The database enforces the list, and the compiler checks every value it can see:

```yql error=E0359
type Status = enum("open", "closed", "on hold");
Music.create table Ticket { id: i64 @pk @auto, status: Status = "open", title: String<80> }!;

Music.Ticket.where(.status == "clsoed").select(.title)!;
```

```text
error[E0359]: "clsoed" is not a value of `enum("closed", "on hold", "open")`
  = help: did you mean "closed"?
```

The same goes for inserts, updates, defaults, `.in([...])` lists and `match` patterns. A `match`
that lists every value needs no `_`:

```yql
type Status = enum("open", "closed", "on hold");
Music.create table Ticket { id: i64 @pk @auto, status: Status = "open", title: String<80> }!;

Music.Ticket.all_rows().select(.title, match .status { "open" => 1, "on hold" => 2, "closed" => 3 } as rank)!;
```

An enum value is text: it works with string methods and fits a `String` column (or a `String<N>`
long enough for every value). The other way needs care, because a string can be anything. A
string known only when the statement runs is converted with the enum's name, which gives NULL for
any other text:

```yql
type Status = enum("open", "closed", "on hold");
Music.create table Ticket { id: i64 @pk @auto, status: Status = "open", title: String<80> }!;

--- Sets a ticket's status from text, keeping "open" for anything unknown.
fn set_status(id: i64, s: String) = Music.Ticket.where(.id == id).update({ status: Status(s) ?? "open" })!;
--- Tickets with a status.
fn by_status(s: Status) = Music.Ticket.where(.status == s).select(.id, .title)!;
```

`by_status` checks its argument when it runs, and the manifest lists the values, so the
application knows them too. A database you did not create with yqlc works the same way: a text
column whose CHECK constraint lists its values (`CHECK (kind IN ('a', 'b'))`) has an enum type.

---

## 7. Nothing at All: Nullability

### 7.1 The problem

In SQL, `NULL` means "unknown", and almost every operation on an unknown is unknown. So
`Composer = 'AC/DC'` is neither true nor false for a row without a composer, and the row silently
disappears from the result. `Composer <> 'AC/DC'` drops it too. `NULL + 1` is `NULL`. Most
nullability bugs in SQL look exactly like this.

### 7.2 The rule

In YQL a value that can be NULL has a type ending in `?`, and **a `T?` can't be used where
a `T` is required**. Comparisons, arithmetic, `++`, string methods, `.in`, `.between`, `abs`,
conditions and row counts all require non-null operands:

```yql error=E0302
Music.Track.where(.Composer == "AC/DC").select(.Name)!;
```

```text
error[E0302]: `String<220>?` may be NULL and cannot be used in a comparison
 --> app.yql:4:19
  |
4 | Music.Track.where(.Composer == "AC/DC").select(.Name)!;
  |                   ^^^^^^^^^ this is `String<220>?`
  |
  = note: NULL never compares equal to anything in SQL, so rows would silently disappear or produce NULL
  = help: provide a default for NULL
  |
4 | Music.Track.where((.Composer ?? "") == "AC/DC").select(.Name)!;
  |                   ~~~~~~~~~~~~~~~~~
  = help: or filter NULLs out first with `.is_some()`
```

Nullable values may be **selected**, **returned**, **written** into nullable columns and **passed**
to `T?` parameters. They just can't be computed with until you decide what NULL means.

### 7.3 Handling NULL

There is deliberately no `unwrap` (E0206 explains why if you try). These are the tools:

| Tool | Type | Meaning | SQL |
|---|---|---|---|
| `x ?? d` | `T` (or `T?` if `d` is nullable) | `x`, or `d` if `x` is NULL | `COALESCE(x, d)` |
| `x.is_null()` | `bool` | whether `x` is NULL | `x IS NULL` |
| `x.is_some()` | `bool` | whether `x` is not NULL | `x IS NOT NULL` |
| `x.is(y)` | `bool` | `x == y`, where NULL equals NULL | `x IS y` |
| `x.is_not(y)` | `bool` | `x != y`, where NULL equals NULL | `x IS NOT y` |
| `x.map(v => f(v))` | `U?` | NULL if `x` is NULL, else `f(x)` | `CASE WHEN x IS NOT NULL THEN … END` |

**A test narrows the type.** After a value has been tested, it is `T` wherever the test guarantees
it is not NULL:

- on the right of `x.is_some() && …` (and of `x.is_null() || …`);
- in the branch of `if x.is_some() { … }` (and in the `else` of `if x.is_null() { … }`);
- in every clause after `.where(x.is_some())`, and in what the query returns.

```yql
Music.Track.where(.Composer.is_some()).select(.Name, .Composer as composer)!;
Music.Track.where(.Composer.is_null() || .Composer.starts_with("A")).select(.Name)!;
Music.Track.where(.TrackId < 5).select(if .Composer.is_some() { .Composer.len() } else { 0 } as n)!;
```

```sql
SELECT "Track"."Name", "Track"."Composer" AS "composer" FROM "Track" WHERE "Track"."Composer" IS NOT NULL;
```

The first query returns `composer` as `String<220>`, not `String<220>?`. Only bare columns and
parameters are narrowed, not computed values. This agrees with SQL's three-valued logic: when the
tested value is NULL, the test alone decides the `&&` or `||`, and an `if` branch runs only when
its condition is true.

**Computing with a value that may be NULL.** `x.map(v => …)` is NULL when `x` is, and otherwise
the result of the lambda for `x` (where `v` is a `T`): "the previous month's total minus one, or
nothing when there is no previous month" is `prev.total.map(t => t - 1)`. It compiles to
`CASE WHEN x IS NOT NULL THEN … END`, so the result is NULL for a NULL `x` even when the lambda
would not give NULL.

`.is` and `.is_not` compare values that may be NULL, and never return NULL themselves. "Every
customer not referred by customer 3, including those referred by nobody" is
`.where(.referred_by.is_not(3))`; with `!=` you would first have to decide what NULL means.

Defaults can chain: `.Composer ?? .Name` is a `String<220>` because `.Name` is never NULL. Note that
`??` has the **lowest** precedence of all operators (Appendix B), so it almost always needs
parentheses: `.Composer ?? "" == "AC/DC"` means `.Composer ?? ("" == "AC/DC")`, which is a type
error. Write `(.Composer ?? "") == "AC/DC"`.

Comparing with the literal `null` is always a mistake in SQL, and YQL suggests the right test:

```yql error=E0302
Music.Track.where(.Composer == null).select(.Name)!;
```

`x ?? null` and `x.is(null)` do nothing useful and are E0302 too. Using these tools on a value that
can never be NULL is legal but pointless, so it raises a lint: `useless_default` for `??` and
`useless_null_check` for `.is_null()` / `.is_some()` and for `.is` / `.is_not` between values that
are never NULL (use `==` / `!=`).

### 7.4 Where NULLs come from

Besides nullable columns, NULL can come from:

- **outer joins**: after `left_join`, every column of the joined table is nullable (§10.4);
- **division**: `a / b`, `a // b` and `a % b` return NULL in SQL when `b` is zero, so their type
  is `T?` unless the divisor is known to be nonzero: a nonzero constant, an integer whose CHECK
  constraint excludes 0 (`CHECK (price > 0)`, §6.6), `count()` in a group (a group has at least one
  row), or a conversion of one of these (`f64(count())`) (§8.2);
- **aggregates over no rows**: `sum`, `avg`, `min` and `max` without `.group_by` (§11.2);
- **`T?` parameters** of functions (§13.3);
- **`.first()`**, which may find no row at all; this shows in an exported function's return type
  (§13.5).

### 7.5 One exception: join keys

Inside a join condition, `==` between two **bare columns** accepts nullable columns, because SQL
never matches NULL keys, which is exactly what a join should do. This is explained in §10.5.

---

## 8. Expressions

### 8.1 Operators

```text
arithmetic   +  -  *  /  //  %      (unary -)
strings      ++
comparison   ==  !=  <  <=  >  >=
logic        &&  ||  !               (or: and  or  not)
null         ??
```

The full precedence table is in Appendix B. The short version: method calls bind tightest, then
unary operators, then `* / // %`, then `+ - ++`, then comparisons, then `&&`, then `||`, and `??`
binds loosest of all.

Comparisons cannot be chained: `1 < x < 9` is E0104. Write `1 < x && x < 9` or `x.between(2, 8)`.

Unary `!` binds tighter than `==`, as in Rust: `!.TrackId == 5` means `(!.TrackId) == 5`, which
is a type error. Write `!(.TrackId == 5)` or `.TrackId != 5`.

### 8.2 Arithmetic

Both operands of an arithmetic operator must have the **same** type, and the result has that type.
`Decimal + f64`, `i64 * i32` and `i64 + f64` are all E0301.

| Operator | Operands | Meaning |
|---|---|---|
| `+` `-` `*` | numbers | as usual |
| `/` | numbers | division; on integers it truncates toward zero: `-7 / 2` is `-3` |
| `//` | integers only | **floor** division: `-7 // 2` is `-4` |
| `%` | integers only | remainder, with the sign of the dividend: `-7 % 2` is `-1` |
| unary `-` | numbers | negation |

`/` and `//` only differ for negative operands. `//` on `f64` or `Decimal` is E0316 (use `/`),
and so is `%` on them. Strings are concatenated with `++`, never `+` (E0316, with a fix).

```yql
Music.Track.where(.TrackId == 1).select(.Milliseconds / 1000 as a, .Milliseconds // 1000 as b, .Milliseconds % 1000 as c)!;
```

```sql
SELECT CASE WHEN (typeof(("Track"."Milliseconds" / 1000)) = 'integer')
         THEN ("Track"."Milliseconds" / 1000)
         ELSE json_extract('{}', 'yqlc: integer overflow') END AS "a",
       CASE WHEN (typeof(("Track"."Milliseconds" / 1000 - ("Track"."Milliseconds" % 1000 <> 0 AND "Track"."Milliseconds" < 0))) = 'integer')
         THEN ("Track"."Milliseconds" / 1000 - ("Track"."Milliseconds" % 1000 <> 0 AND "Track"."Milliseconds" < 0))
         ELSE json_extract('{}', 'yqlc: integer overflow') END AS "b",
       "Track"."Milliseconds" % 1000 AS "c" FROM "Track" WHERE "Track"."TrackId" = 1;
```

The `CASE … typeof(…) = 'integer'` around `/` and `//` is an overflow check: SQLite turns an
integer overflow (here only `i64::MIN / -1`) into a real instead of failing, so YQL checks the
result and stops the statement with `yqlc: integer overflow`. `%` cannot overflow. Section 18.5
lists all the arithmetic checks.

**Division and NULL.** SQL returns NULL when dividing by zero. YQL therefore types `a / b`,
`a // b` and `a % b` as `T?` unless the divisor is known to be nonzero, and dividing by a constant
zero, even a computed one like `(1 - 1)`, is E0317. A divisor is known to be nonzero when it is a
nonzero constant, an integer column whose CHECK constraint excludes 0 (§6.6), `count()` in a
group, or a conversion of one of these, such as `f64(count())`:

```yql error=E0302
Music.Track.where(.Milliseconds / .MediaTypeId > 1000).select(.Name)!;
```

```yql
Music.Track.where((.Milliseconds / .MediaTypeId ?? 0) > 1000).select(.Name)!;
Music.Track.all_rows().group_by(.AlbumId).select(.AlbumId, f64(sum(.Milliseconds)) / f64(count()) as avg_ms)!;
```

In the second query `avg_ms` is `f64`, not `f64?`: every group has at least one row.

### 8.3 Constants are computed by the compiler

Constant parts of expressions are evaluated at compile time, at every optimizer level:

- **Integers** are computed exactly as SQLite would, and checked for overflow:
  `9223372036854775807 + 1` is E0313, not a silent switch to floating point.
- **Decimals** `+`, `-`, `*` and `/` are computed **exactly**, so `0.1d + 0.2d` becomes the literal
  `0.3` even on SQLite, which only has floating point, and `1d / 4d` becomes `0.25`. A quotient
  that never ends, like `1d / 3d`, has no exact value and raises `inexact_decimal`.
- **Strings**: `"a" ++ "b"` becomes `'ab'`.

```yql
Music.Track.where(.TrackId == 1).select(1000 * 60 as ms_per_minute, 0.1d + 0.2d as exact)!;
```

```sql
SELECT 60000 AS "ms_per_minute", 0.3 AS "exact" FROM "Track" WHERE "Track"."TrackId" = 1;
```

Decimal arithmetic that involves a **column** is a different story on SQLite; see
`inexact_decimal` in §18.2.

### 8.4 Comparisons and logic

`==` and `!=` work on every type except `Json`. `<`, `<=`, `>` and `>=` need an **orderable**
type: numbers, strings, dates and times. `bool`, `Bytes`, `Uuid` and `Json` cannot be ordered
(E0316). Both sides must have the same type (string lengths may differ), and neither may be
nullable.

`==` and `!=` on `f64` raise the `float_equality` lint, because floating point values are rarely
exactly equal. Compare with a tolerance, or use `Decimal`.

`&&`, `||` and `!` need `bool` operands, and `and`, `or`, `not` are the same operators spelled as
words. A `bool?` operand is E0302: decide what NULL means with `(x ?? false)`. A `bool` column can
be used as a condition directly, as in `.where(.active)`.

### 8.5 Strings

Strings are concatenated with `++`. The result's length is the sum of the operand lengths (§6.5):

```yql
Music.Track.where(.TrackId == 1).select(.Name ++ "!" as loud)!;
```

| Method | Result | SQL on SQLite | Notes |
|---|---|---|---|
| `.len()` | `i64` | `length(x)` | number of characters |
| `.lower()`, `.upper()` | same type | `lower(x)`, `upper(x)` | ASCII letters only on SQLite (§18.2) |
| `.trim()` | same type | `trim(x, char(32, 9, 10, 11, 12, 13))` | strips spaces, tabs and line breaks at both ends |
| `.contains(s)` | `bool` | `instr(x, s) > 0` | `s` is plain text, never a pattern |
| `.starts_with(s)` | `bool` | `substr(x, 1, n) = s`; for a literal, `x GLOB 's*'` | the same; the GLOB form can use an index |
| `.ends_with(s)` | `bool` | `substr(x, -n) = s` | the same |
| `.like(pattern)` | `bool` | `x GLOB …` | `%` any text, `_` one character (§8.6) |
| `.truncate(n)` | `String<n>` | `substr(x, 1, n)` | the first `n` characters |
| `.substr(start, len)` | `String<len>` | `substr(x, start + 1, len)` | `len` characters from position `start`, **counting from 0** |
| `.repeat(k)` | `String<N*k>` | `replace(hex(zeroblob(k)), '00', x)` | the text `k` times |
| `.replace(from, to)` | `String` | `replace(x, from, to)` | every `from` becomes `to`; an empty `from` changes nothing |
| `.find(s)` | `i64?` | `NULLIF(instr(x, s), 0) - 1` | the position of the first `s`, **counting from 0**; NULL when it is not there |

The receiver and every argument must be non-null. `.truncate(n)` takes a non-negative integer
literal, because the result type needs `n` at compile time. `.substr` and `.repeat` also take
computed `i64` values: the result is then as long as the text (`.substr`) or an unbounded `String`
(`.repeat`), and a negative computed start, length or count counts as 0. A negative literal is
E0313.

`.replace` returns an unbounded `String`, because the text may grow; it keeps the `String<N>` of
its receiver only when both arguments are literals and the replacement is no longer than what it
replaces. `.find` is nullable instead of returning a magic `-1`, so "not found" must be handled:

```yql
Music.Customer.where(.CustomerId <= 3).select(.Email.replace("@", " at ") as spelled, .Email.substr(0, .Email.find("@") ?? 0) as user)!;
```

String matching is **case-sensitive** on every database. For a match that ignores case, lower both
sides: `.Name.lower().like("%rock%")` (on SQLite `.lower()` changes ASCII letters only, §18.2). `.contains`, `.starts_with` and
`.ends_with` treat their argument as literal text, so user input can never act as a wildcard. They
work with parameters and columns too:

```yql
--- Tracks whose name starts with the given text.
fn tracks_starting_with(prefix: String) = Music.Track.where(.Name.starts_with(prefix)).select(.Name)!;
```

```sql
-- name: tracks_starting_with :many
-- params: ?1 prefix String
SELECT "Track"."Name" FROM "Track" WHERE (SELECT substr(s, 1, length(p)) = p FROM (SELECT "Track"."Name" AS s,
  CASE WHEN typeof(?1) = 'text' AND instr(CAST(?1 AS BLOB), x'00') = 0 THEN ?1
       ELSE json_extract('{}', 'yqlc: parameter prefix is not a valid String') END AS p));
```

The `CASE` is the runtime check every parameter gets (§18.5). Because `prefix` is used twice, the
checked value is computed once in a small subquery and named `p`, instead of writing the check
out twice.

### 8.6 Patterns with `.like`

`.like(pattern)` matches a whole string against a pattern in which `%` matches any text (also the
empty text) and `_` matches exactly one character. A backslash makes the next `%`, `_` or `\`
literal. Any other escape in a pattern is E0006.

Because the pattern is written in a string literal, and string literals have their own escapes
(§5.2), the pattern's backslash must itself be written `\\`. So the pattern "100, then a percent
sign" is written `"100\\%"`:

```yql
Music.Track.where(.Name.like("Love%") || .Name.like("%100\\%%")).select(.Name)!;
```

```sql
SELECT "Track"."Name" FROM "Track" WHERE ("Track"."Name" GLOB 'Love*') OR ("Track"."Name" GLOB '*100%*');
```

On SQLite, `.like` compiles to `GLOB`, because SQLite's `LIKE` ignores case and YQL's matching
never does. Characters that are special in GLOB (`*`, `?`, `[`) are escaped for you.

The pattern may also be computed: from a column, from text joined with `++`, or from a parameter.
It then means exactly what the same literal would mean, and the SQL converts it to a GLOB pattern
when the statement runs. Only the escapes can go wrong at run time: a `\` not followed by `%`, `_`
or `\` makes the statement fail with `yqlc: invalid like pattern …`, where a literal would have been
E0006. Title tracks, whose name starts with their album's title:

```yql
Music.Track.join(Music.Album).where(.Track.Name.like(.Album.Title ++ "%")).select(.Track.Name)!;
```

A pattern that contains a **parameter** of an exported function hands the wildcards to whoever
calls it: `%` and `_` in the value match anything. That is sometimes the point (a search box that
documents its wildcards), but more often a surprise, so it raises the `like_param` lint. For plain
user input, use `.contains`, `.starts_with` or `.ends_with`, which never treat their argument as a
pattern. When you do want a pattern, say why:

```yql
--- Tracks whose name matches a pattern typed by a user.
#allow(like_param, "the search box documents % and _ to its users")
fn search(pattern: String<50>) = Music.Track.where(.Name.like(pattern)).select(.Name).limit(20)!;
```

```yql error=like_param
fn search(pattern: String<50>) = Music.Track.where(.Name.like(pattern)).select(.Name).limit(20)!;
```

The parameter is still a bound value, never SQL text: the lint is about the wildcards, not about
injection.

### 8.7 Membership and ranges

```yql
Music.Track.where(.TrackId.in([1, 2, 3]) || .Milliseconds.between(1000, 2000)).select(.Name)!;
```

```sql
SELECT "Track"."Name" FROM "Track" WHERE ("Track"."TrackId" IN (1, 2, 3)) OR ("Track"."Milliseconds" BETWEEN 1000 AND 2000);
```

- `.in([a, b, …])` takes a list literal. Its elements may be any expressions of the receiver's
  type, columns included, but none may be nullable, and `null` is not allowed in the list. An empty
  list is E0318, because it would always be false. `.in(...)` also takes a subquery (§9.7).
  `.in([...])` with a list on `f64` raises `float_equality` (`.in(query)` compares stored values and does not).
- `.between(lo, hi)` is inclusive on both ends and needs an orderable type. The receiver and both
  bounds must be non-null.

### 8.8 Numeric functions

`abs(x)` takes a non-null number and keeps its type. `abs` of the smallest `i64` or `i32` constant
is E0313, because the result would not fit. Rounding, `greatest` and `least` are described in §8.11,
and the aggregates `count`, `sum`, `avg`, `min` and `max` in chapter 11.

### 8.9 Conditional values: `if` and `match`

`if` chooses a value by conditions and becomes SQL's searched `CASE`. Because an `if` is a value,
the `else` is required:

```yql
Music.Track.where(.TrackId < 5).select(.Name, if .Milliseconds > 300000 { "long" } else if .Milliseconds > 200000 { "mid" } else { "short" } as length)!;
```

```sql
SELECT "Track"."Name", CASE WHEN "Track"."Milliseconds" > 300000 THEN 'long' WHEN "Track"."Milliseconds" > 200000 THEN 'mid' ELSE 'short' END AS "length" FROM "Track" WHERE "Track"."TrackId" < 5;
```

`match` compares one value with literal patterns and becomes a simple `CASE`:

```yql
Music.Track.where(.TrackId < 5).select(.Name, match .MediaTypeId { 1 => "MPEG", 2 => "AAC", _ => "other" } as kind)!;
```

The rules keep `CASE` from silently producing NULL:

- every branch has the same type (string lengths may differ; the result has the longest);
- a `null` branch takes the type of the others and makes the result nullable;
- the matched value must be non-null, and patterns are literals of its type;
- a `match` must cover every value: it needs a `_ => …` arm unless the arms are `true` and `false`
  (E0340), because a value that matches no arm would become NULL;
- an arm that can never be reached (a repeated value, or anything after `_`) is an error (E0339).

```yql error=E0340
Music.Track.where(.TrackId == 1).select(match .MediaTypeId { 1 => "MPEG" } as kind)!;
```

### 8.10 Dates and times

`Date`, `Time` and `DateTime` values come from columns, from literals (§5.4), and from two
functions that read the clock:

| Function | Result | SQL on SQLite |
|---|---|---|
| `now()` | `DateTime` | `datetime('now')` |
| `today()` | `Date` | `date('now')` |

Both are in **UTC**, not in the server's local time zone, and both have the same value everywhere
in one statement.

**Checked formats.** SQLite stores dates as text, and its date functions return NULL for text in
any other format than `YYYY-MM-DD`, `HH:MM:SS` or `YYYY-MM-DD HH:MM:SS[.fff]`. A `DateTime` column
holding `2021/01/31` would make `.year()` NULL although its type is `i32`. That can't happen:
tables made with `create table` (chapter 15) refuse such text with a CHECK constraint, and a column
whose format nothing enforces is checked when it is read, so the statement fails with
`yqlc: Invoice.InvoiceDate holds a value that is not DateTime` instead (§18.5). If you know the
stored values are right, the file can say so and skip those checks:

```yql
#allow(unenforced_types, "Chinook stores every date as YYYY-MM-DD HH:MM:SS");

Music.Invoice.where(.InvoiceId == 1).select(.InvoiceDate.year() as y)!;
```

**Parts of a date.** These methods take a non-null receiver and return an `i32`:

| Method | Works on | SQL on SQLite |
|---|---|---|
| `.year()`, `.month()`, `.day()` | `Date`, `DateTime` | `CAST(strftime('%Y', x) AS INTEGER)`, … |
| `.hour()`, `.minute()`, `.second()` | `Time`, `DateTime` | `CAST(strftime('%H', x) AS INTEGER)`, … |
| `.date()` | `DateTime` | `date(x)`, a `Date` |

`.second()` drops fractions of a second. Because the parts are `i32` and an unsuffixed integer
literal is an `i64`, compare them with `i32` literals:

```yql
Music.Invoice.where(.InvoiceDate.year() == 2022i32 && .InvoiceDate.month() == 3i32).select(.InvoiceId, .InvoiceDate.day() as day)!;
```

```sql
SELECT "Invoice"."InvoiceId", CAST(strftime('%d', "Invoice"."InvoiceDate") AS INTEGER) AS "day" FROM "Invoice"
  WHERE (CAST(strftime('%Y', "Invoice"."InvoiceDate") AS INTEGER) = 2022) AND (CAST(strftime('%m', "Invoice"."InvoiceDate") AS INTEGER) = 3);
```

```yql error=E0301
Music.Invoice.where(.InvoiceDate.year() == 2022).select(.InvoiceId)!;
```

The compiler suggests `2022i32`. Asking a `Date` for its hour, or a `Time` for its year, is E0316.

**Intervals.** `days(n)`, `hours(n)`, `minutes(n)`, `seconds(n)`, `months(n)` and `years(n)` take an
`i64` and describe a span of time. An interval is not a value of its own: it can only be added to or
subtracted from a date, written **after** it. The result has the type of the date:

| Expression | Result |
|---|---|
| `DateTime ± days/hours/minutes/seconds/months/years` | `DateTime` |
| `Date ± days/months/years` | `Date` |

```yql
Music.Invoice.where(.InvoiceId == 1).select(.InvoiceDate + days(30) as due, .InvoiceDate.date() + months(1) as next_month)!;
```

```sql
SELECT (SELECT CASE WHEN typeof(v) = 'text' AND v GLOB '[0-9][0-9][0-9][0-9]-*'
                    AND (v IS datetime(v) OR (v IS strftime('%Y-%m-%d %H:%M:%f', v) AND v NOT GLOB '*.000'))
               THEN v ELSE json_extract('{}', 'yqlc: a date shifted outside the years 0000-9999') END
          FROM (SELECT datetime("Invoice"."InvoiceDate", '+30 days') AS v)) AS "due",
       (SELECT CASE WHEN typeof(v) = 'text' AND v GLOB '[0-9][0-9][0-9][0-9]-*' AND v IS date(v)
               THEN v ELSE json_extract('{}', 'yqlc: a date shifted outside the years 0000-9999') END
          FROM (SELECT date(date("Invoice"."InvoiceDate"), '+1 months') AS v)) AS "next_month"
  FROM "Invoice" WHERE "Invoice"."InvoiceId" = 1;
```

SQLite's dates span the years 0000 to 9999, and its date functions return NULL for a result
outside them (and can write a negative year). YQL wraps each shift in a check (the
`(SELECT CASE … FROM (SELECT … AS v))`, which computes the shifted date once and checks it like
any `Date` / `DateTime` value), so the statement fails with
`yqlc: a date shifted outside the years 0000-9999` instead, and the result of date arithmetic is
never nullable (§18.4).

The count may be a parameter or an expression, and dates may come from parameters too:

```yql
--- Invoices from the week before a moment chosen by the application.
fn week_before(since: DateTime) = Music.Invoice.where(.InvoiceDate >= since - days(7)).select(.InvoiceId, .Total)!;

--- Invoices older than a number of days.
fn older_than(n: i64) = Music.Invoice.where(.InvoiceDate + days(n) < now()).select(.InvoiceId)!;
```

```sql
-- name: week_before :many
-- params: ?1 since DateTime
SELECT "Invoice"."InvoiceId", "Invoice"."Total" FROM "Invoice" WHERE "Invoice"."InvoiceDate" >= (SELECT CASE WHEN … END
  FROM (SELECT datetime(
    CASE WHEN typeof(?1) = 'text' AND ?1 GLOB '[0-9][0-9][0-9][0-9]-*'
          AND (?1 IS datetime(?1) OR (?1 IS strftime('%Y-%m-%d %H:%M:%f', ?1) AND ?1 NOT GLOB '*.000')) THEN ?1
         ELSE json_extract('{}', 'yqlc: parameter since is not a valid DateTime') END, '-7 days') AS v));

-- name: older_than :many
-- params: ?1 n i64
SELECT "Invoice"."InvoiceId" FROM "Invoice" WHERE (SELECT CASE WHEN … END FROM (SELECT datetime("Invoice"."InvoiceDate",
  (CASE WHEN typeof(?1) = 'integer' THEN ?1 ELSE json_extract(…) END) || ' days') AS v)) < datetime('now');
```

A `DateTime` parameter is checked like every parameter: the application must bind text in the
canonical format (`2024-01-31 13:05:00`), or the statement fails.

A `Date` has no time of day, so adding hours, minutes or seconds to it is E0354; convert it with
`DateTime(x)` first. An interval anywhere else (on its own, before the date, on a number, or on a
`Time`) is E0354 as well:

```yql error=E0354
Music.Invoice.where(.InvoiceId == 1).select(.InvoiceDate.date() + hours(12) as noon)!;
```

Month and year arithmetic follows SQLite, where a day that does not exist in the target month
overflows into the next one: `date"2024-01-31" + months(1)` is `2024-03-02` (§18.4).

**Differences.** `a.diff_days(b)` takes two `Date`s or two `DateTime`s and returns the number of
whole days from `b` to `a` as an `i64`, truncated toward zero: it is negative when `a` is earlier,
and 23 hours count as 0 days. It computes on Unix seconds (milliseconds for `DateTime`), so it is
exact.

```yql
Music.Invoice.where(.InvoiceId == 1).select(today().diff_days(.InvoiceDate.date()) as age_days)!;
```

`a.diff_seconds(b)` does the same for two `DateTime`s or two `Time`s in whole seconds. Hours or
fractional days follow from it: `f64(a.diff_seconds(b)) / 3600.0`.

**Formatting.** `d.weekday()` is the day of the week as a number, 0 for Sunday to 6 for Saturday.
`d.format("…")` turns a date or time into text. The format is a string literal in which `%Y` is
the year, `%m` the month, `%d` the day, `%H` `%M` `%S` the time, `%f` seconds with milliseconds,
`%j` the day of the year, `%w` the weekday, `%W` the week of the year and `%%` a percent sign (a
`Time` takes only `%H %M %S %f %%`). Any other specifier is E0313: SQLite returns NULL for one it does not know, and these are the
ones every supported version formats.

```yql
Music.Invoice.where(.InvoiceId <= 3).select(.InvoiceDate.format("%Y-%m") as month, .InvoiceDate.weekday() as weekday)!;
```

```sql
SELECT ((CAST(strftime('%s', date('now')) AS INTEGER) - CAST(strftime('%s', date("Invoice"."InvoiceDate")) AS INTEGER)) / 86400) AS "age_days"
  FROM "Invoice" WHERE "Invoice"."InvoiceId" = 1;
```

Mixing a `Date` and a `DateTime` is E0301: convert one side with `Date(x)` or `DateTime(x)` (§6.4).

### 8.11 Math functions

| Function | Argument | Result | SQL on SQLite |
|---|---|---|---|
| `abs(x)` | number | same type | `abs(x)` |
| `ceil(x)`, `floor(x)` | `f64` or `Decimal` | same type | plain arithmetic |
| `round(x)`, `round(x, n)` | `f64` or `Decimal` | same type | `round(x, n)` |
| `greatest(a, b, …)` | two or more values of one orderable type | that type | `max(a, b, …)` |
| `least(a, b, …)` | the same | that type | `min(a, b, …)` |

The arguments must be non-null. `n`, the number of digits after the point, is an integer literal
from 0 to 15, and `round(x)` means `round(x, 0)`. Halves round **away from zero**: `round(2.5)` is
`3.0` and `round(-2.5)` is `-3.0`. `ceil` and `floor` compile to arithmetic rather than to SQLite's
`ceil`/`floor`, which exist only in builds with the math extension.

```yql
Music.Track.where(.TrackId < 5).select(.Name, round(f64(.Milliseconds) / 60000.0, 1) as minutes, greatest(.Milliseconds, 300000) as at_least)!;
```

```sql
SELECT "Track"."Name", round(CAST("Track"."Milliseconds" AS REAL) / 60000.0, 1) AS "minutes", max("Track"."Milliseconds", 300000) AS "at_least"
  FROM "Track" WHERE "Track"."TrackId" < 5;
```

An integer is already whole, so `ceil`, `floor` and `round` on one do nothing, and yqlc says so
(E0319, with a fix that removes the call):

```yql error=E0319
Music.Track.where(.Milliseconds > 600000).select(.Name, round(.Milliseconds) as r)!;
```

`greatest` and `least` compare values of **one row**; `min` and `max` are aggregates over many rows
(§11.2). `greatest(.Milliseconds, 1.5)` is E0301, because the types differ, and strings may have
different lengths (the result has the longest).

### 8.12 Raw SQL: `raw<T>`

Sometimes SQLite has a function or an operator that YQL has no form for. `raw<T>("…")` writes
that piece of SQL directly, as a value of type `T`. Values go in through `{}` **slots**, one YQL
expression per slot:

```yql
#allow(raw_sql, "GLOB character classes have no YQL form")
Music.Track.where(raw<bool>("{} GLOB '[XYZ]*'", .Name)).select(.Name)!;
```

```sql
SELECT "Track"."Name" FROM "Track"
  WHERE (SELECT CASE WHEN typeof(v) = 'integer' AND v IN (0, 1) THEN v
                ELSE json_extract('{}', 'yqlc: raw SQL returned a value that is not bool') END
         FROM (SELECT (("Track"."Name") GLOB '[XYZ]*') AS v));
```

yqlc does not understand the text, so it makes sure the text cannot do more than its job:

- **The SQL is a string literal** (E0357). Text glued together from values could carry an injection,
  so `raw<bool>("Name = '" ++ name ++ "'")` is refused. Values enter only through slots, and each
  slot is compiled like any YQL expression: a column becomes its quoted name, a parameter a bound
  placeholder, and the value is put in parentheses.
- **The text is one expression** (E0357, with the reason). It may not contain `;`, comments or
  parameter markers (`?`, `:x`, `@x`, `$x`, `#x`); its parentheses and quotes must balance; and it
  may not use `select`, `values`, `in` with a table, aggregates or window functions, which would
  change the shape of the query around it without yqlc knowing. Text inside quotes is copied as it
  is. Outside quotes, `{{` and `}}` stand for literal braces.
- **Functions are known and deterministic** (E0357). A function call must name one of SQLite's
  scalar functions that give the same result for the same arguments: string functions (`instr`,
  `replace`, `printf`, `hex`, …), `coalesce` / `iif` / `nullif`, `cast`, the date functions, the
  math functions (`sqrt`, `pow`, `ln`, …) and the scalar JSON functions. `random()` is refused,
  because the generated SQL may evaluate the expression more than once (`docs/SPEC.md` §26 has
  the full list).
- **The slots and the values match** (E0308): `raw<bool>("{} > {}", .TrackId)` is one value short.
- **The result is checked** when the statement runs, like every value the database does not vouch
  for (§18.5): a `raw<bool>` that returns `2`, or a `raw<i64>` that returns text, fails the
  statement. A non-null `T` also rejects NULL; write `raw<String?>(…)` when NULL is possible.
- **Every use is reviewed.** `raw` always raises the `raw_sql` lint, which is a warning and so an
  error by default. `#allow(raw_sql, "reason")` on the item accepts it, and the reason goes into the
  manifest (§17.4).

```yql error=raw_sql
Music.Track.where(.TrackId == 1).select(raw<f64>("sqrt({})", f64(.Milliseconds)) as r)!;
```

```yql error=E0357
#allow(raw_sql, "an aggregate cannot hide in raw SQL")
Music.Track.all_rows().select(raw<i64>("count(*)") as n)!;
```

## 9. Queries

### 9.1 The shape of a query

A query starts from a table and passes through methods, each of which returns a new query.
Think of an assembly line: the table goes in at the left, each method takes the rows it is
given and passes on a changed set, and the `!` at the end collects what comes out:

```text
Music.Track            -- every row of Track (needs a marker before it can run)
  .where(…)            -- keep some rows
  .select(…)           -- choose the output columns
  .order_by(…)         -- sort
  .limit(…)            -- keep the first n
  !                    -- run it
```

YQL requires the methods in **execution order**, so the code reads in the order the database
evaluates it. This rules out a whole family of misunderstandings, such as sorting after limiting
or filtering after projecting.

```text
table → .all_rows() → joins → .where → .group_by → .where (groups)
      → .distinct / .order_by → .offset / .limit / .first
```

The precise rules (all E0310 unless noted):

- `.all_rows()` comes directly after the table (E0309).
- Joins come before every other clause, except that a `.where(...)` may come before an inner, left
  or cross join (§10.4).
- `.where` comes before `.group_by`, projection, ordering, de-duplication and limits. After
  `.group_by`, a `.where` filters groups (§11.3) and must come before ordering and limits.
- `.order_by` and `.distinct` come before `.limit`, `.offset` and `.first`, in either order.
- After `.first()`, only `.select(...)` / `.all_cols()` may follow.
- `.select(...)` and `.all_cols()` may appear anywhere after the row filters and `.group_by`, except that a
  `.select` with aggregates must come before limits and `.distinct` (§11.2).
- `.limit` and `.offset` may be written in either order.

Each clause may be applied once (E0311). Use one `.order_by(a, b)` with several keys, not two
calls. The exception is `.where`: several calls are combined with AND.

```yql error=E0310
Music.Track.all_rows().limit(5).order_by(.Name).select(.Name)!;
```

```text
error[E0310]: `.order_by()` must come before `.limit()`
 --> app.yql:6:32
  |
6 | Music.Track.all_rows().limit(5).order_by(.Name).select(.Name)!;
  |                                ^^^^^^^^^^^^^^^^ `.order_by()` here
  |                       --------- `.limit()` was applied first
  |
  = note: ordering after limiting would sort an arbitrary subset of rows
  = help: move `.order_by(...)` before `.limit(...)`
```

### 9.2 Filtering

`.where(condition)` keeps the rows for which the condition is true. The condition must be a
non-null `bool` (E0301, E0302) and must depend on the row (§4.4). Several `.where` calls are
combined with AND, and identical conditions are removed:

```yql
Music.Track.where(.Milliseconds > 300000).where((.GenreId ?? 0) == 1).select(.Name)!;
```

```sql
SELECT "Track"."Name" FROM "Track" WHERE ("Track"."Milliseconds" > 300000) AND (COALESCE("Track"."GenreId", 0) = 1);
```

Aggregates are not allowed in a `.where` before `.group_by` (E0325).

### 9.3 Selecting columns

`.select(...)` takes one or more expressions. A plain column (`.Name`, `.Track.Name` or `t.Name`)
keeps its name. Any computed column **must** be named with `as` (E0315), and `as` is only allowed
here and in `.returning(...)` (E0106 elsewhere):

```yql
Music.Track.where(.TrackId == 1).select(.Name, .Milliseconds // 1000 as secs)!;
```

```yql error=E0315
Music.Track.where(.TrackId == 1).select(.Milliseconds // 1000)!;
```

Output column names must be unique, ignoring letter case, because many databases and client
libraries ignore it (E0315). An output name may be a keyword: `.Name as type` is fine. A plain
column renamed with `as` is emitted as `"Track"."Name" AS "title"`.

### 9.4 Ordering

`.order_by(k1, k2, …)` sorts by each key in turn. `.desc()` reverses a key and `.asc()` states
the default explicitly; both are only valid inside `.order_by` (E0312 elsewhere).

NULLs always sort **last**, in both directions and on every database, so a result never depends
on the dialect's defaults. yqlc adds `NULLS LAST` to every nullable key:

```yql
Music.Track.all_rows().order_by(.Composer.desc(), .TrackId).limit(3).select(.Name)!;
```

```sql
SELECT "Track"."Name" FROM "Track" ORDER BY "Track"."Composer" DESC NULLS LAST, "Track"."TrackId" LIMIT 3;
```

Keys may be any orderable expression (numbers, strings, dates and times), such as `.Name.len()`
or `.Bytes ?? 0`. Ordering by a `bool` is E0316. Ordering keys must depend on the row:
`.order_by(1)` would mean "the first column" in SQL, so YQL rejects it (E0320). Ordering keys
cannot be constants.

After `.select(...)`, a key can also name an output column:

```yql
Music.Track.where(.TrackId < 6).select(.Name, .Name.len() as chars).order_by(.chars.desc(), .Name)!;
```

```sql
SELECT "Track"."Name", length("Track"."Name") AS "chars" FROM "Track" WHERE "Track"."TrackId" < 6 ORDER BY length("Track"."Name") DESC, "Track"."Name";
```

When the table has a column of the same name and the output is something else
(`.select(.Milliseconds as Bytes).order_by(.Bytes)`), the name is ambiguous (E0324): give the
output another name, or order before the `.select` to use the table's column. In a join, where a
bare `.name` is otherwise ambiguous (§10.2), it means the output column.

### 9.5 Limits

```yql
Music.Track.all_rows().order_by(.TrackId).offset(20).limit(10).select(.Name)!;
```

```sql
SELECT "Track"."Name" FROM "Track" ORDER BY "Track"."TrackId" LIMIT 10 OFFSET 20;
```

`.limit(n)` and `.offset(n)` take any non-null `i64` that does not depend on the row: a constant,
a parameter of an exported function, or a value computed from them. A negative constant is E0313,
and a count that reads the row (`.limit(.TrackId)`) is E0320, because SQL has one count for the
whole query. An `.offset` without a `.limit` is emitted as `LIMIT -1 OFFSET n`, SQLite's spelling
of "no limit".

A count that is not a constant is emitted as `max(…, 0)`: in SQLite a negative `LIMIT` means "no
limit", and YQL makes sure a bad argument can never turn a limited query into a full table scan
(§13.2). Pages are the usual case:

```yql
--- One page of tracks, counting pages from 0.
fn page(n: i64, size: i64) = Music.Track.all_rows().order_by(.TrackId).select(.Name).limit(size).offset(n * size)!;
```

`n * size` is checked for overflow like any integer arithmetic (§18.5).

`.first()` is `.limit(1)` and marks the result as *at most one row*. That matters for exported
functions (§13.5). `.first()` cannot be combined with `.limit` (E0311), but it can follow
`.offset`. After `.first()`, only `.select(...)` / `.all_cols()` may follow.

### 9.6 Distinct

`.distinct()` removes duplicate output rows. It must come before row limits, because removing
duplicates after limiting would return fewer rows than asked for. With `.distinct()`, every
ordering key must also be selected (E0331): after duplicates are merged, an unselected key could
have several values per output row, so the order would be undefined.

```yql
Music.Track.all_rows().distinct().order_by(.Composer).select(.Composer)!;
```

```yql error=E0331
Music.Track.all_rows().distinct().order_by(.Name).select(.Composer)!;
```

---

### 9.7 Subqueries

A query can be used inside another one. `q.exists()` is `true` when `q` has at least one row, and
`x.in(q)` is `true` when `x` is one of the values of `q`'s single column:

```yql
Music.Track.where(.GenreId.is_some() && .GenreId.in(Music.Genre.where((.Name ?? "") == "Jazz").select(.GenreId))).select(.Name)!;
```

A subquery can refer to the row of the query around it through **lambda parameters**. This is a
*correlated* subquery: albums that have a track longer than ten minutes:

```yql
Music.Album.where(a => Music.Track.where(t => (t.AlbumId ?? 0) == a.AlbumId && t.Milliseconds > 600000).exists()).select(.Title)!;
```

```sql
SELECT "Album"."Title" FROM "Album" WHERE EXISTS (SELECT 1 AS "one" FROM "Track" WHERE (COALESCE("Track"."AlbumId", 0) = "Album"."AlbumId") AND ("Track"."Milliseconds" > 600000));
```

`.Col` always means the innermost query; the enclosing row is reached only through its lambda
name. When the same table appears at several levels, yqlc gives each its own SQL name (`Track_2`).
Subqueries follow the usual rules: they need `.where(...)` or `.all_rows()`, run on the same
database as the query around them (E0204), and an `.exists()` that does not refer to the row is
the same for every row, so it cannot be a filter on its own (E0320).

**No `NOT IN` trap.** In SQL, `x NOT IN (…)` is never true when the list contains a NULL, a classic
source of empty results. YQL ignores NULLs in the subquery's column, so `!x.in(q)` simply means
"none of the values":

```yql
Music.Genre.where(!.GenreId.in(Music.Track.where(.TrackId < 100).select(.GenreId))).select(.Name)!;
```

**Queries as values.** A query that returns a single value can be used wherever a value is
expected: as an output column, in a comparison, in an update. This is a *scalar subquery*. Each
album with its artist's name and its number of tracks:

```yql
Music.Album.where(.AlbumId <= 3).select((a) => (
  a.Title,
  Music.Artist.where(.ArtistId == a.ArtistId).select(.Name) as artist,
  Music.Track.where((.AlbumId ?? 0) == a.AlbumId).select(count() as n) as tracks
))!;
```

```sql
SELECT "Album"."Title",
  (SELECT "Artist"."Name" FROM "Artist" WHERE "Artist"."ArtistId" = "Album"."ArtistId") AS "artist",
  (SELECT COUNT(*) AS "n" FROM "Track" WHERE COALESCE("Track"."AlbumId", 0) = "Album"."AlbumId") AS "tracks"
  FROM "Album" WHERE "Album"."AlbumId" <= 3;
```

The query must select exactly **one column** (E0344), and it must return **at most one row**.
SQL would quietly take the first of several rows, so YQL only accepts a query that cannot return
more, and says so when it can't tell (E0355):

- an aggregate without `.group_by(...)`: always exactly one row, like `count()` above;
- `.first()` or `.limit(1)`: you chose the row;
- a `.where` that fixes every column of the table's primary key or of a unique index with `==`,
  on a single table, like the artist lookup above. Parts of a key, or a join, are not enough.

```yql error=E0355
Music.Album.where(.AlbumId <= 3).select((a) => (a.Title, Music.Track.where((.AlbumId ?? 0) == a.AlbumId).select(.Name) as track))!;
```

The error suggests `.first()`. With an order, that picks a meaningful row, here the longest track:

```yql
Music.Album.where(.AlbumId <= 3).select((a) => (a.Title, Music.Track.where((.AlbumId ?? 0) == a.AlbumId).order_by(.Milliseconds.desc()).select(.Name).first() as longest))!;
```

When there is no row, the value is NULL, so a scalar subquery has a **nullable** type: `artist` is
a `String<120>?` (it would be even if `Name` were not nullable), and `longest` a `String<200>?`.
The aggregate case is the exception: it always has its row, so `count()` stays an `i64`. Its
value can still be NULL when the aggregate is, like `max` over an empty table:

```yql error=E0302
Music.Track.where(.Milliseconds == Music.Track.all_rows().select(max(.Milliseconds) as m)).select(.Name)!;
```

```yql
Music.Track.where((t) => t.Milliseconds > (Music.Track.all_rows().select(max(.Milliseconds) as m) ?? 0) - 60000).select(.Name)!;
```

A few more details:

- A computed column inside the subquery needs a name (`count() as n`), and so does the subquery
  in `.select` (`as tracks`), as every computed column does (E0315).
- A method of values written after the query (`.is_some()`, `.is_null()`, `.len()`, `.lower()` …)
  applies to the query's value: `q.first().is_some()` is true when the first row exists and its
  value is not NULL. To test only for a row, use `q.exists()`.
- The value carries no collation: SQLite compares the result of a subquery as plain text
  (`BINARY`), whatever the collation of the column it came from.

### 9.8 Combining queries

`.union`, `.union_all`, `.intersect` and `.except` combine the rows of two queries. Both sides
return the same number of columns with the same types, matched by position; the names come from
the left side. Ordering and limits apply to the combination, so they come after it, and order by
output columns:

```yql
Music.Genre.where(.GenreId < 4).select(.Name).union(Music.MediaType.where(.MediaTypeId < 3).select(.Name)).order_by(.Name)!;
```

To filter or reshape combined rows, name the combination with `let` (§12.1) and query that.

## 10. Joining Tables

### 10.1 Joining by foreign key

A **join** puts the rows of two tables side by side when a condition holds, so that a question
can use data that is stored in separate tables (§0.7 shows it step by step). The condition is
nearly always "this column holds the other table's key", a **foreign key**.

Chinook declares `Track.AlbumId → Album.AlbumId`. Because there is exactly one foreign key
between the two tables, `.join` can work out the condition:

```yql
Music.Track.join(Music.Album).where(.Track.TrackId < 10).select(.Track.Name, .Album.Title as album)!;
```

Joins can be chained. Each new table is matched against **all** tables already in the query, so
`InvoiceLine` can be joined with `Track` and then with `Invoice`:

```yql
Music.InvoiceLine.join(Music.Track).join(Music.Invoice).where(.Invoice.InvoiceId == 1).select(.Track.Name)!;
```

```sql
SELECT "Track"."Name" FROM "InvoiceLine" JOIN "Track" ON "InvoiceLine"."TrackId" = "Track"."TrackId"
  JOIN "Invoice" ON "InvoiceLine"."InvoiceId" = "Invoice"."InvoiceId" WHERE "Invoice"."InvoiceId" = 1;
```

If there is no foreign key, or more than one (as when joining a table to itself), YQL asks you
to write the condition (E0503) and lists the candidates. Foreign keys are matched without regard
to letter case, as SQLite does, and a foreign key without target columns refers to the primary
key.

Joins come directly after the table (and `.all_rows()`), before every other clause. A query that
joins still needs `.where` or `.all_rows()`:

```yql
Music.Track.all_rows().join(Music.Album).select(.Track.Name, .Album.Title as album)!;
```

Only tables of the same database can be joined (E0204). A query can be joined too (§10.6).

### 10.2 Naming columns in a join

With several tables, `.Name` is ambiguous (E0323, with a fix when only one table has the column).
There are two ways to say which table you mean:

- **Qualify**: `.Track.Name`, `.Album.Title`.
- **Use a lambda** that names the tables in order, one parameter per table:

```yql
Music.Track.join(Music.Album).join(Music.Artist)
  .where((t, al, ar) => (ar.Name ?? "") == "AC/DC")
  .select((t, al, ar) => (t.Name, al.Title as album))!;
```

A lambda must have exactly one parameter per table (E0329), with distinct names (E0205). Its body
may be a tuple `(a, b as x)` in `.select`, `.order_by`, `.group_by` and `.returning`. A lambda
parameter is a whole row: `t.Name` is a value, `t` alone is not (E0312). Lambdas work with a single
table too: `.select(t => t.Name)`.

### 10.3 Self-joins

To join a table to itself, give the condition and name both copies with a lambda. Qualifying with
`.Employee.LastName` would be ambiguous, so only lambdas can tell the copies apart. In the SQL, the
second copy is aliased `Employee_2`:

```yql
Music.Employee.all_rows()
  .left_join(Music.Employee, (e, m) => e.ReportsTo == m.EmployeeId)
  .select((e, m) => (e.LastName, m.LastName as boss))!;
```

```sql
SELECT "Employee"."LastName", "Employee_2"."LastName" AS "boss" FROM "Employee"
  LEFT JOIN "Employee" AS "Employee_2" ON "Employee"."ReportsTo" = "Employee_2"."EmployeeId";
```

### 10.4 Join kinds and nullability

| Method | Rows kept | Becomes nullable |
|---|---|---|
| `.join(T)` | only matching pairs | nothing |
| `.left_join(T)` | every row on the left | the columns of `T` |
| `.right_join(T)` | every row of `T` | the columns of the tables already in the query |
| `.full_join(T)` | every row on both sides | everything |
| `.cross_join(T)` | every combination | nothing; denied by the `cross_join` lint |

Nullability follows the data: after a `left_join`, a track may have no genre, so `.Genre.Name` is a
`String<120>?` and `.Genre.GenreId` is an `i64?`, even though `GenreId` is `NOT NULL` in its table:

```yql
Music.Track.all_rows().left_join(Music.Genre).select(.Track.Name, (.Genre.Name ?? "unknown") as genre)!;
```

`.cross_join(T)` takes no condition. It is denied by default because it multiplies row counts; allow
it with a reason when you mean it (§16.4).

**Filtering first.** A `.where(...)` may come before a `.join`, `.left_join` or `.cross_join`: it
filters the rows so far, and those joins keep or drop each of them whole, so it means the same as
the filter after the join. It often reads better when the filter is about the first table:

```yql
Music.Album.where(.AlbumId < 3).left_join(Music.Track).select(.Album.Title, .Track.Name)!;
```

Before a `right_join` or `full_join` it is E0310: they add rows of the joined table that the filter
has not seen. To filter the table you join, join a query (§10.6).

### 10.5 Explicit conditions and nullable keys

A second argument gives the join condition as a lambda over all tables so far, including the new
one. It must be a non-null `bool` that depends on the rows.

`ReportsTo` in the self-join above is nullable, yet `e.ReportsTo == m.EmployeeId` is accepted.
Inside a **join condition**, comparing two bare columns with `==` is allowed even when they are
nullable, because SQL never matches NULL keys, which is exactly what a join should do. The exception
covers only `==` between bare columns at the top of the condition, alone or joined with `&&`. Under
`!` or `||`, with `!=` or `<`, or inside a larger expression, NULL would change the meaning, so the
strict rules of chapter 7 apply again:

```yql error=E0302
Music.Employee.all_rows()
  .join(Music.Employee, (e, m) => !(e.ReportsTo == m.EmployeeId))
  .select((e, m) => (e.LastName, m.LastName as other))!;
```

```yql
Music.Employee.all_rows()
  .join(Music.Employee, (e, m) => e.ReportsTo == m.EmployeeId && e.Title == m.Title)
  .select((e, m) => (e.LastName, m.LastName as colleague))!;
```

The exception does not change any types: the columns of an inner join keep their declared types,
and outer joins still make their side nullable.

### 10.6 Joining a query

A join can also take a **query**, such as a grouped count. Each album with its number of tracks,
the biggest first:

```yql
Music.Album.all_rows()
  .join(Music.Track.all_rows().group_by(.AlbumId).select(.AlbumId, count() as n), (a, t) => a.AlbumId == t.AlbumId)
  .order_by(.Track.n.desc(), .Album.AlbumId)
  .select(.Album.Title, .Track.n as tracks)
  .limit(3)!;
```

```sql
WITH "Track:join" AS (SELECT "Track"."AlbumId", COUNT(*) AS "n" FROM "Track" GROUP BY "Track"."AlbumId")
SELECT "Album"."Title", "Track"."n" AS "tracks" FROM "Album"
  JOIN "Track:join" AS "Track" ON "Album"."AlbumId" = "Track"."AlbumId"
  ORDER BY "Track"."n" DESC, "Album"."AlbumId" LIMIT 3;
```

- The query becomes a CTE, named in the query after its **first table**: here `Track`, so its
  columns are `.Track.AlbumId` and `.Track.n`. When that name is already in the query (a query over
  `Track` joined to `Track`), it is `Track_2`, and a lambda tells the two apart. A `let` (§12.1)
  keeps its own name.
- The condition is required (E0503). Foreign keys belong to tables, and the query's columns need
  not be the table's.
- The query is computed once for the statement, so inside a subquery it cannot refer to the rows of
  the queries around it (E0356). It follows the usual rules: `.where(...)` or `.all_rows()`, and the
  same database (E0204).

---

## 11. Grouping and Aggregates

### 11.1 Groups

A **group** is the set of rows that share the same value of some column: all the tracks of one
album, all the invoices of one customer. A summary such as "how many" or "how much" is then
computed once per group (§0.8 has a worked picture).

`.group_by(keys…)` turns the rows into **groups**, one output row per group. From then on,
each output column must be either a grouping key or an **aggregate**:

```yql
Music.Track.all_rows()
  .group_by(.AlbumId)
  .select(.AlbumId, count() as tracks, sum(.Milliseconds) as total)
  .order_by(count().desc())!;
```

```yql error=E0307
Music.Track.all_rows().group_by(.AlbumId).select(.AlbumId, .Name)!;
```

```text
error[E0307]: `.Name` is not grouped
 --> app.yql:7:60
  |
7 | Music.Track.all_rows().group_by(.AlbumId).select(.AlbumId, .Name)!;
  |                                                            ^^^^^ neither a `.group_by(...)` key nor inside an aggregate
  |
  = note: after `.group_by(...)` each output row is a group
  = help: add it to `.group_by(...)`, or aggregate it, e.g. `max(...)`
```

Grouping keys may be expressions. A selected expression counts as grouped when it is **the same
expression** as a key:

```yql
Music.Track.all_rows().group_by(.Milliseconds // 60000).select(.Milliseconds // 60000 as minutes, count() as n)!;
```

Keys must depend on the row (E0320) and cannot be `Json` (E0316). Use one `.group_by(a, b)` call
for several keys (E0311). A grouped query cannot use `.all_cols()` (E0307), and ordering keys must
be grouped or aggregated as well.

### 11.2 Aggregate functions

| Function | Argument | Result |
|---|---|---|
| `count()` | — | `i64`, the number of rows |
| `count(x)` | any type except `Json` | `i64`, the number of non-NULL `x` |
| `count_distinct(x)` | any type except `Json` | `i64`, the number of different non-NULL `x` |
| `sum(x)`, `sum_distinct(x)` | number | same type (`i32` grows to `i64`) |
| `avg(x)`, `avg_distinct(x)` | number | `f64` for `i32`, `i64` and `f64`; `Decimal` for `Decimal` |
| `min(x)`, `max(x)` | orderable | same type |

The `_distinct` forms count, add or average each different value once (`COUNT(DISTINCT x)`), so
"how many different customers ordered" is one call:

```yql
Music.Invoice.all_rows().select(count_distinct(.CustomerId) as customers)!;
```

```sql
SELECT COUNT(DISTINCT "Invoice"."CustomerId") AS "customers" FROM "Invoice";
```

They cannot be window functions (SQLite has no DISTINCT window aggregates, E0353).

The argument must depend on the row: `count(1)` is E0320, write `count()`. `count(x)` on a
nullable `x` raises `count_nullable`, because it silently skips NULLs; use `count()` to count rows.
The lint stays quiet for the usual way to count the matches of a `left_join`: `count(x)` of a
column that is NOT NULL in its table, so it is NULL only for rows without a match (§10.4).
`count_distinct` never raises it: NULL is not a value to count.

**Grouping by a key.** When every column of a table's primary key (or of another unique key
without NULLs) is a `.group_by` key, each group holds exactly one row of that table, so the
table's other columns count as grouped too:

```yql
Music.Customer.all_rows()
    .join(Music.Invoice)
    .group_by(.Customer.CustomerId)
    .select(.Customer.FirstName, .Customer.LastName, count() as invoices)!;
```

With `.group_by`, `sum`, `avg`, `min` and `max` are nullable only when their argument is, because
every group has at least one row. Without `.group_by`, a `.select` with aggregates turns the whole
query into **one group** that may be **empty**, so these aggregates are nullable:

```yql
Music.Track.where(.Milliseconds > 600000).select(count() as n, (sum(.Milliseconds) ?? 0) as total)!;
```

In such a one-row query, every selected column must be an aggregate (E0307), and an aggregating
`.select` must come before `.limit`, `.offset`, `.first` and `.distinct` (E0310), because SQL
aggregates before it limits.

Aggregates may appear in `.select`, in a `.where` after `.group_by`, and in `.order_by` after
`.group_by`. Anywhere else, and inside another aggregate, they are E0325. `sum` and `avg` of a
`Decimal` raise `inexact_decimal` on SQLite (§18.2).

### 11.3 Filtering groups

A `.where` **after** `.group_by` filters groups (SQL's `HAVING`). It may use aggregates, grouping
keys, and output columns by their names, which are inlined:

```yql
Music.Track.all_rows().group_by(.AlbumId).select(.AlbumId, count() as tracks).where(.tracks > 20)!;
```

```sql
SELECT "Track"."AlbumId", COUNT(*) AS "tracks" FROM "Track" GROUP BY "Track"."AlbumId" HAVING COUNT(*) > 20;
```

A group filter may also come before the `.select`, and then it can only use aggregates and keys:

```yql
Music.Track.all_rows().group_by(.AlbumId).where(count() > 20).select(.AlbumId, count() as n)!;
```

A `.where` **before** `.group_by` filters rows, as usual. The two are different operations, and
YQL keeps them apart by position. Two rules prevent confusion with output names:

- An output name that is also a different table column (`count() as TrackId`) cannot be used in
  a group filter (E0324). Rename it.
- An aggregate output column cannot be used inside another aggregate, as in `max(.tracks)` (E0325).

### 11.4 Window functions

An aggregate collapses its rows into one. A **window function** computes a value from a set of
related rows, its *window*, but keeps every row. It is written as a function call followed by
`.over(...)`, which describes the window with two optional named arguments:

- `partition_by:` splits the rows into independent groups, like `.group_by` but without collapsing
  them;
- `order_by:` orders the rows inside each partition, with `.desc()` / `.asc()` as in `.order_by`.

Each takes one expression or a list `[a, b]`. Besides `.over`, only calls of your own functions
take named arguments (§13.1); `name: value` anywhere else is E0308.

```yql
Music.Track.where(.TrackId <= 5).select(
  .Name,
  .AlbumId,
  count().over(partition_by: .AlbumId) as album_tracks,
  row_number().over(partition_by: .AlbumId, order_by: .Milliseconds.desc()) as pos
)!;
```

```sql
SELECT "Track"."Name", "Track"."AlbumId", COUNT(*) OVER (PARTITION BY "Track"."AlbumId") AS "album_tracks",
       row_number() OVER (PARTITION BY "Track"."AlbumId" ORDER BY "Track"."Milliseconds" DESC) AS "pos"
  FROM "Track" WHERE "Track"."TrackId" <= 5;
```

| Function | Result | Value for each row |
|---|---|---|
| `row_number()` | `i64` | 1, 2, 3, … in window order |
| `rank()` | `i64` | position, with gaps after ties (1, 1, 3) |
| `dense_rank()` | `i64` | position, without gaps (1, 1, 2) |
| `percent_rank()` | `f64` | `(rank - 1) / (rows - 1)`, from 0 to 1 |
| `cume_dist()` | `f64` | the fraction of rows up to and including this one and its ties |
| `ntile(n)` | `i64` | the bucket from 1 to `n`; `n` is a positive integer literal |
| `lag(x)`, `lag(x, k)`, `lag(x, k, default)` | type of `x` | `x` of the row `k` rows earlier (`k` defaults to 1) |
| `lead(x)`, `lead(x, k)`, `lead(x, k, default)` | type of `x` | `x` of the row `k` rows later |
| `first_value(x)` | type of `x` | `x` of the first row of the window |
| `count()`, `count(x)`, `sum(x)`, `avg(x)`, `min(x)`, `max(x)` | as in §11.2 | the aggregate over the window |

`lag` and `lead` are nullable, because the first (or last) rows have no neighbour, unless a
non-null `default` is given. `k` is a non-negative integer literal. A windowed aggregate is nullable
only when its argument is, since its window always contains the current row.

Every function except the aggregates needs `order_by:` (E0353): without an order, "the previous
row" or "the first row" would be whichever row the database happens to read first.

```yql error=E0353
Music.Track.all_rows().select(.Name, rank().over(partition_by: .AlbumId) as r)!;
```

A window function without `.over(...)`, or `.over(...)` on something that is not a window function
or aggregate, is E0352, and the compiler suggests the missing window:

```yql error=E0352
Music.Track.all_rows().select(.Name, row_number() as r)!;
```

**Where windows may appear.** SQL computes window functions after filtering and grouping, so they
are allowed only in `.select(...)` and `.order_by(...)`. In a `.where`, a `.group_by`, a write,
inside an aggregate or inside another window function they are E0351 (and in the step of a
`let rec`, E0342):

```yql error=E0351
Music.Track.where(row_number().over(order_by: .Name) <= 10).select(.Name)!;
```

A windowed aggregate does not turn the query into one group, so `count().over()` keeps every row
and can sit next to plain columns. A query with `.group_by` may use windows over its groups, and
their keys may then use the group's aggregates:

```yql
Music.Track.all_rows()
  .group_by(.GenreId)
  .order_by(rank().over(order_by: count().desc()), .GenreId)
  .select(.GenreId, count() as tracks, rank().over(order_by: count().desc()) as place)!;
```

```sql
SELECT "Track"."GenreId", COUNT(*) AS "tracks", rank() OVER (ORDER BY COUNT(*) DESC) AS "place"
  FROM "Track" GROUP BY "Track"."GenreId" ORDER BY rank() OVER (ORDER BY COUNT(*) DESC), "Track"."GenreId" NULLS LAST;
```

### 11.5 Running totals and neighbouring rows

With `order_by:`, an aggregate becomes a **running** value: SQL's default window is the partition
from its first row up to the current row (and rows that tie with it in the order). Ordering by a
unique key, such as the primary key, gives a plain running total:

```yql
Music.Track.where((.AlbumId ?? 0) == 1).order_by(.TrackId).select(.Name, .Milliseconds, sum(.Milliseconds).over(order_by: .TrackId) as running)!;
```

```sql
SELECT "Track"."Name", "Track"."Milliseconds", SUM("Track"."Milliseconds") OVER (ORDER BY "Track"."TrackId") AS "running"
  FROM "Track" WHERE COALESCE("Track"."AlbumId", 0) = 1 ORDER BY "Track"."TrackId";
```

If the order key has ties, tied rows are added together and share one running value; add a unique
key to the list (`order_by: [.Milliseconds, .TrackId]`) to step through them one by one.

`preceding:` and `following:` limit an aggregate (or `first_value`) to the rows around the current
one: a number of rows, or `unbounded` for all of them. A side that is not given is the current row.
A moving sum of this track and the two before it, and a running total counted row by row:

```yql
Music.Track.where((.AlbumId ?? 0) == 1).order_by(.TrackId).select(
    .Name,
    sum(.Milliseconds).over(order_by: .TrackId, preceding: 2) as last_three,
    sum(.Milliseconds).over(order_by: .TrackId, preceding: unbounded) as running,
)!;
```

```sql
SUM("Track"."Milliseconds") OVER (ORDER BY "Track"."TrackId" ROWS BETWEEN 2 PRECEDING AND CURRENT ROW)
```

They need `order_by:`, and the ranking functions, `lag` and `lead` do not take them (E0353). A
frame counts rows one by one, so order by a unique key: among tied rows, which ones fall inside the
frame is arbitrary.

`lag` and `lead` read the neighbouring rows. Here the previous track's name, and the length of the
next track with 0 after the last one:

```yql
Music.Track.where(.TrackId <= 5).order_by(.TrackId).select(
  .TrackId,
  lag(.Name).over(order_by: .TrackId) as previous,
  lead(.Milliseconds, 1, 0).over(order_by: .TrackId) as next_ms
)!;
```

```sql
SELECT "Track"."TrackId", lag("Track"."Name", 1) OVER (ORDER BY "Track"."TrackId") AS "previous",
       lead("Track"."Milliseconds", 1, 0) OVER (ORDER BY "Track"."TrackId") AS "next_ms"
  FROM "Track" WHERE "Track"."TrackId" <= 5 ORDER BY "Track"."TrackId";
```

`previous` is a `String<200>?`; `next_ms` is an `i64`, because the default fills the gap. The
window's order is independent of the query's `.order_by`; give both when the output order matters.

### 11.6 The top N of each group

"The three longest tracks of every album" needs a rank per album and a filter on that rank. The
filter can't be in the same query, because `.where` runs before window functions (E0351). Number
the rows in a `let` (§12.1) and filter the named query:

```yql
let ranked = Music.Track.all_rows()
  .select(.Name, .AlbumId, row_number().over(partition_by: .AlbumId, order_by: [.Milliseconds.desc(), .TrackId]) as pos);

ranked.where(.pos <= 3).order_by(.AlbumId, .pos).select(.AlbumId, .pos, .Name)!;
```

```sql
WITH "ranked" AS (SELECT "Track"."Name", "Track"."AlbumId",
    row_number() OVER (PARTITION BY "Track"."AlbumId" ORDER BY "Track"."Milliseconds" DESC, "Track"."TrackId") AS "pos"
  FROM "Track")
SELECT "ranked"."AlbumId", "ranked"."pos", "ranked"."Name" FROM "ranked" WHERE "ranked"."pos" <= 3
  ORDER BY "ranked"."AlbumId" NULLS LAST, "ranked"."pos";
```

`.TrackId` in the window order breaks ties, so exactly three tracks are kept even when two have the
same length. Use `rank()` instead of `row_number()` to keep every track that ties for third place.

---

## 12. Naming Things: Aliases

Long queries are easier to read, and easier to change, when their parts have names. This
chapter shows how to name an expression or a query once and use it in many places. An **alias**
gives a name to an expression or a query:

```yql
alias long = .Milliseconds > 300000;
alias rock = Music.Track.where((.GenreId ?? 0) == 1);

Music.Track.where(long).select(.Name)!;
rock.order_by(.Name).select(.Name)!;
```

Aliases are **inlined**: `long` is replaced by its definition wherever it is used, and type-checked
there, against the row of the query that uses it. An alias produces no SQL of its own, and an alias
that is never used is only reported by the `unused_alias` lint; errors in its body show up where it
is used, pointing at both places.

Three properties make aliases safe:

- **Hygiene.** An alias body only sees names defined before the alias. It can't capture a
  lambda parameter or a function parameter at the place where it is used.
- **No cycles.** An alias can only refer to earlier items, so recursion is impossible.
- **Immutability.** A name is defined once (E0205). There is no reassignment.

An alias of a query keeps its methods. When the alias already applies a `.where`, adding
`.all_rows()` at the use site is redundant (E0306). An alias of a bare table, on the other hand,
can be used like the table itself:

```yql
alias tracks = Music.Track;
tracks.all_rows().select(.Name)!;
```

Aliases can use other aliases. Each use copies the definition, so a chain of aliases that each use
the previous one twice doubles in size at every level; yqlc caps how much one statement may expand
(E0330) and how deeply aliases may nest (32 levels, E0322).

Lint attributes on an alias apply to its body wherever it is used (§16.4).

---

### 12.1 Named queries: `let`

`alias` copies an expression; `let` names a **query** and becomes a common table expression
(`WITH … AS`). A `let` is checked once and then behaves like a read-only table whose columns are
the query's output columns, with their names and types:

```yql
let long = Music.Track.where(.Milliseconds > 600000).select(.AlbumId, .Name);
long.all_rows().order_by(.Name).select(.Name, .AlbumId)!;
```

```sql
-- -O0
WITH "long" AS (SELECT "Track"."AlbumId", "Track"."Name" FROM "Track" WHERE "Track"."Milliseconds" > 600000) SELECT "long"."Name", "long"."AlbumId" FROM "long" ORDER BY "long"."Name";
-- -O1 (the default): a `let` read once that only filters and projects is merged into the query (§17.5)
SELECT "Track"."Name", "Track"."AlbumId" FROM "Track" WHERE "Track"."Milliseconds" > 600000 ORDER BY "Track"."Name";
```

A `let` follows the row rules (`.where(...)` or `.all_rows()`); without `.select` it keeps every
column. Using it is a query like any other (`long.all_rows()` reads all of *its* rows), `let`s can
build on each other, and they can be joined (with an explicit condition, since a `let` has no
foreign keys). A `let` cannot be written to (E0336), and it cannot have the name of a table of its
database (E0341), because in SQL it would hide that table.

### 12.2 Recursive queries: `let rec`

`let rec name = base.union_all(step)` defines a recursive query: the base rows, then the step
applied to the rows found so far, until no new rows appear. The management chain of Chinook:

```yql
let rec chain = Music.Employee.where(.ReportsTo.is_null()).select(.EmployeeId, 0 as depth)
  .union_all(Music.Employee.all_rows().join(chain, (e, c) => e.ReportsTo == c.EmployeeId).select((e, c) => (e.EmployeeId, c.depth + 1 as depth)));
chain.all_rows().order_by(.depth, .EmployeeId).all_cols()!;
```

The step must read `chain` exactly once and directly (in a join, not in a subquery), return
columns that fit the base's, and must not group, aggregate or use `.distinct()` (E0342). Making
sure the recursion ends is up to the query.

A series starts from a table of constants (§12.4):

```yql
let rec days = Music.values([{ d: date"2024-01-01" }]).union_all(days.where(.d < date"2024-01-07").select(.d + days(1) as d));
days.all_rows().select(.d)!;
```

### 12.3 How long a `let` lives: `let view` and `let temp`

A plain `let` lives for one statement: it is a CTE in each statement that uses it. Two keywords
after `let` make it last longer:

| Written | Lives | SQL |
|---|---|---|
| `let x = q;` | the statement that uses it | `WITH "x" AS (…)` |
| `let view x = q!;` | in the database, until dropped | `CREATE VIEW "x" AS …` |
| `let temp x = q!;` | until the connection that runs the script closes | `CREATE TEMP VIEW "x" AS …` |

Creating a view is a schema change (chapter 15), so it is fired with `!`, and later statements
read it by name like a read-only table:

```yql
let long = Music.Track.where(.Milliseconds > 600000).select(.TrackId, .Name);
let view long_tracks = long.where(.TrackId < 1000).select(.TrackId, .Name)!;

long_tracks.all_rows().order_by(.Name).select(.Name)!;
```

```sql
CREATE VIEW "long_tracks" AS /* yqlc: {"TrackId":"i64","Name":"String<200>"} */
  WITH "long" AS (SELECT "Track"."TrackId", "Track"."Name" FROM "Track" WHERE "Track"."Milliseconds" > 600000)
  SELECT "long"."TrackId", "long"."Name" FROM "long" WHERE "long"."TrackId" < 1000;
SELECT "long_tracks"."Name" FROM "long_tracks" ORDER BY "long_tracks"."Name";
```

- The `let`s a view reads go inside it, because a view cannot see the `WITH` of a statement.
- The comment records the YQL types of the view's columns. SQLite does not know the types of
  computed columns, so a later program that reads the view from the database gets them from there.
  Such reads are checked at run time (§18.5), so a wrong comment can only make a statement fail.
- An exported function cannot read a `let temp` (E0349): the application runs it on its own
  connection, where the temporary view does not exist. Make it a `let view` instead.
- `view` and `temp` are lifetimes only before a name: `let view = q;` is a plain `let` called `view`.

A recursive query can be a view too, with `let rec view` (or `let rec temp`). The view holds the
whole recursion:

```yql
let rec view chain = Music.Employee.where(.ReportsTo.is_null()).select(.EmployeeId, 0 as depth)
  .union_all(Music.Employee.all_rows().join(chain, (e, c) => e.ReportsTo == c.EmployeeId).select((e, c) => (e.EmployeeId, c.depth + 1 as depth)))!;
chain.where(.depth == 2).select(.EmployeeId)!;
```

```sql
CREATE VIEW "chain" AS /* yqlc: {"EmployeeId":"i64","depth":"i64"} */
  WITH RECURSIVE "chain" AS (… UNION ALL …) SELECT "chain"."EmployeeId", "chain"."depth" FROM "chain";
SELECT "chain"."EmployeeId" FROM "chain" WHERE "chain"."depth" = 2;
```

`.drop()` removes a view, whether the file created it or it was already in the database. A view
holds no rows, so there is nothing for `.all_rows()` to acknowledge (it is E0306 here), and no
data is lost, so it raises no `drop_in_script`. Uses of the view after the drop are E0201:

```yql
let view long_tracks = Music.Track.where(.Milliseconds > 600000).select(.TrackId, .Name)!;
long_tracks.all_rows().select(.Name)!;
Music.long_tracks.drop()!;
```

```sql
…
DROP VIEW "long_tracks";
```

`.truncate()` and other writes to a view remain E0336.

### 12.4 Tables of constants: `values`

`Db.values([...])` is a small table written in the query: a list of records, all with the same
fields. It is queried like a `let`, and is handy for lookup bands, a list of years, or the first
row of a series:

```yql
let bands = Music.values([
    { lo: 0, hi: 180000, label: "short" },
    { lo: 180000, hi: 420000, label: "medium" },
    { lo: 420000, hi: 100000000, label: "long" },
]);

Music.Track.all_rows()
    .join(bands, (t, b) => t.Milliseconds >= b.lo && t.Milliseconds < b.hi)
    .group_by(.bands.label)
    .select(.bands.label, count() as tracks)!;
```

```sql
WITH "#values"("lo", "hi", "label") AS (VALUES (0, 180000, 'short'), (180000, 420000, 'medium'), (420000, 100000000, 'long')),
  "bands" AS (SELECT "values"."lo", "values"."hi", "values"."label" FROM "#values" AS "values")
SELECT "bands"."label", COUNT(*) AS "tracks" FROM "Track" JOIN "bands" ON … GROUP BY "bands"."label";
```

- A column's type is the common type of its values, as for `if` branches: `null` in one row makes
  it nullable, and strings take the longest length. Different types are E0301, and rows with
  different fields are E0334.
- Values are constants or parameters; they cannot read a row (the table is computed once for the
  statement). An empty list is E0318.
- It needs no `.all_rows()`: you wrote every row, so reading them all is the point (`.all_rows()`
  on it is E0306). It cannot be written to (E0336).

## 13. Functions

A **function** is a named query with **parameters**: values that the caller supplies each time.
An application does not run one fixed query; it runs "the albums of artist *x*" for many values of
*x*. Writing that as a function lets the compiler check it once and lets the application call it by
name with real values (§0.10 is a gentle first look).

Functions come in two kinds, and the `!` decides which:

| | Template | Exported query |
|---|---|---|
| body ends with `!` | no | yes |
| what it is | an alias with parameters | a named, prepared statement |
| checked | at every call, with the real arguments | once, at its definition |
| parameters become | the argument expressions | bound placeholders `?1`, `?2`, …, checked at run time |
| can be called from YQL | yes | no (E0326) |
| appears in the output | no | yes, with a `-- name:` header and a manifest entry |

### 13.1 Templates: functions without `!`

A function whose body is not fired is a **template**. Each call is inlined, just like an alias
with arguments:

```yql
fn longer_than(ms: i64) = .Milliseconds > ms;
fn gmail(q: Query<Customer>) = q.where(.Email.ends_with("@gmail.com"));

Music.Track.where(longer_than(600000)).select(.Name)!;
gmail(Music.Customer).select(.FirstName, .Email)!;
```

```sql
SELECT "Track"."Name" FROM "Track" WHERE "Track"."Milliseconds" > 600000;
SELECT "Customer"."FirstName", "Customer"."Email" FROM "Customer" WHERE substr("Customer"."Email", -10) = '@gmail.com';
```

Parameters are typed, and arguments are checked at every call:

- A **value** parameter accepts an argument of exactly its type. A `T` also fits a `T?`, a
  shorter `String<N>` fits a longer one, any string fits `String`, and `null` fits a `T?`.
- A **`Query<T>`** parameter accepts a query over exactly table `T` of one database, without
  joins. Write `Query<Track>`, or `Query<Music.Track>` when several databases have a `Track`.
  Queries cannot be nullable.

```yql error=E0301
fn longer_than(ms: i64) = .Milliseconds > ms;
Music.Track.where(longer_than(1.5)).select(.Name)!;
```

Inside the body, a parameter always has its **declared** type, whatever the argument. A body
written for `i64?` must handle NULL even when a caller passes a non-null value, so a template is
correct for every caller, not only for the ones it happens to have:

```yql
fn or_zero(x: i64?) = x ?? 0;
Music.Track.where(.Milliseconds > or_zero(.Bytes)).select(.Name)!;
Music.Track.where(.Milliseconds > or_zero(null)).select(.Name)!;
```

Arguments can be passed by name, in any order, after the positional ones. Each parameter gets
exactly one argument (E0308 otherwise):

```yql
fn between_ids(q: Query<Music.Track>, lo: i64, hi: i64) = q.where(.TrackId >= lo && .TrackId <= hi);
between_ids(Music.Track, hi: 4, lo: 2).select(.Name)!;
```

A template sees the **row of the query that calls it**: in `longer_than`, `.Milliseconds` is a
column of whatever query uses it. It does not see the caller's lambda parameters or local aliases.

A query passed to a template keeps its methods. `gmail` adds a `.where`, so a caller passing
`Music.Customer.all_rows()` gets a redundant-marker error (E0306): the safety markers are checked
on the final, inlined statement.

### 13.2 Exported queries: functions with `!`

A function whose body **is** fired is an **exported query**: a named, parameterized statement
for your application. Its parameters become numbered placeholders, never text in the SQL:

```yql
--- The longest tracks of an album.
fn album_tracks(album: i64, n: i64) = Music.Track
  .where((.AlbumId ?? 0) == album)
  .order_by(.Milliseconds.desc())
  .limit(n)
  .select(.Name, .Milliseconds)!;
```

```sql
-- name: album_tracks :many
-- params: ?1 album i64, ?2 n i64
SELECT "Track"."Name", "Track"."Milliseconds" FROM "Track"
  WHERE COALESCE("Track"."AlbumId", 0) = CASE WHEN typeof(?1) = 'integer' THEN ?1 ELSE json_extract('{}', 'yqlc: parameter album is not a valid i64') END
  ORDER BY "Track"."Milliseconds" DESC
  LIMIT max(CASE WHEN typeof(?2) = 'integer' THEN ?2 ELSE json_extract('{}', 'yqlc: parameter n is not a valid i64') END, 0);
```

Every use of a parameter is wrapped in a check of its type. The application binds the values, and
SQLite would accept almost anything: the text `'7'` for `album` would quietly match no row. With
the check, a value that is not what the parameter's type says makes
the statement fail with an error that names the parameter (§18.5). The check is a constant for
the statement, so it does not stop SQLite from using an index.

Note `max(…, 0)` around the limit: in SQLite a negative `LIMIT` means "no limit". YQL makes sure a
bad argument can never turn a limited query into a full table scan. Placeholders are numbered, so
a parameter used twice is bound once.

Parameters of exported functions must be values (E0328); a `Query<T>` parameter only makes sense
for templates. A `String<N>` parameter is checked for its length too: a longer argument fails the
statement with `yqlc: parameter name is not a valid String<50>`, wherever the parameter is used.
The limit also goes into the manifest (§17.4), so bindings can reject such a value before sending it.

Exported functions are statements, not functions you can call from YQL (E0326). To reuse their
logic, put it in a template and call the template from both places. A parameter that is never used
raises `unused_param`, and with `--pedantic` an exported function without a `---` doc comment
raises `missing_doc`.

### 13.3 Parameters and NULL

A parameter declared `T?` may receive NULL from the application. Its placeholder is typed as
nullable in the manifest, and the body must handle it like any nullable value. This is the usual
way to write an optional filter:

```yql
--- Tracks of a genre, or of every genre when `genre` is NULL.
fn tracks_in_genre(genre: i64?) = Music.Track
  .where(genre.is_null() || (.GenreId ?? 0) == genre)
  .select(.Name)!;
```

On the right of `genre.is_null() || …`, `genre` is known not to be NULL, so it is an `i64` there
(§7.3).

### 13.4 Block bodies

A body can also be a block with local aliases. The final expression comes last; a `;` after it
is optional:

```yql
--- Long tracks of an album.
fn long_tracks(album: i64) {
  alias of_album = (.AlbumId ?? 0) == album;
  alias long = .Milliseconds > 300000;
  Music.Track.where(of_album && long).select(.Name)!
}
```

Local aliases can use the parameters and the local aliases above them (E0203 otherwise), and an
unused one raises `unused_alias`. They are visible only inside the body.

A block can also hold **local `let`s**. Like a top-level `let` (§12.1), each one names a query
that becomes a common table expression, here of the statement the function produces. In the SQL
it is called `function.name`, so two functions can use the same local names:

```yql
--- Albums with at least `n` tracks longer than five minutes.
fn albums_with_long_tracks(n: i64) {
  let long = Music.Track.where(.Milliseconds > 300000).select(.AlbumId);
  let counts = long.all_rows().group_by(.AlbumId).select(.AlbumId, count() as tracks);
  counts.where(.tracks >= n).order_by(.tracks.desc()).all_cols()!
}
```

```sql
-- name: albums_with_long_tracks :many
-- params: ?1 n i64
WITH "albums_with_long_tracks.long" AS (SELECT "Track"."AlbumId" FROM "Track" WHERE "Track"."Milliseconds" > 300000),
     "albums_with_long_tracks.counts" AS (SELECT "long"."AlbumId", COUNT(*) AS "tracks"
       FROM "albums_with_long_tracks.long" AS "long" GROUP BY "long"."AlbumId")
SELECT "counts"."AlbumId", "counts"."tracks" FROM "albums_with_long_tracks.counts" AS "counts"
  WHERE "counts"."tracks" >= CASE WHEN typeof(?1) = 'integer' THEN ?1 ELSE json_extract('{}', 'yqlc: parameter n is not a valid i64') END
  ORDER BY "counts"."tracks" DESC;
```

A template with a local `let` gets one CTE per call: calling it twice in one statement gives
`f.name` and `f.name#2`.

A `let` is computed **once per statement**, before any row is looked at. So it cannot depend on
the row the function is used under, for example through a `Query<T>` argument that is a correlated
subquery (E0356). Use a local `alias` there: an alias is copied to where it is used, so it can
refer to that row.

```yql error=E0356
fn first_name(q: Query<Track>) {
  let names = q.select(.Name);
  names.all_rows().order_by(.Name).select(.Name).first()
}
Music.Album.where(.AlbumId < 3).select((al) => (al.Title, first_name(Music.Track.where((.AlbumId ?? 0) == al.AlbumId)) as first))!;
```

```yql
fn first_name(q: Query<Track>) {
  alias names = q;
  names.order_by(.Name).select(.Name).first()
}
Music.Album.where(.AlbumId < 3).select((al) => (al.Title, first_name(Music.Track.where((.AlbumId ?? 0) == al.AlbumId)) as first))!;
```

A local `let` follows the rules of a top-level one: it may not be named like a table (E0341), and
an unused one raises `unused_let`. `let view` and `let temp` create views, which are schema
changes of the script, so they cannot be inside a function (E0349).

`let rec` works inside a function too, and can use the parameters. Everyone below a manager:

```yql
--- Everyone below a manager, nearest first.
fn reports(boss: i64) {
  let rec under = Music.Employee.where(.EmployeeId == boss).select(.EmployeeId, .LastName, 0 as depth)
    .union_all(Music.Employee.all_rows().join(under, (e, u) => (e.ReportsTo ?? 0) == u.EmployeeId).select((e, u) => (e.EmployeeId, e.LastName, u.depth + 1 as depth)));
  under.where(.depth > 0).order_by(.depth, .EmployeeId).select(.LastName, .depth)!
}
```

It becomes `WITH RECURSIVE "reports.under" AS (…)` in the exported statement.

### 13.5 Return types

An optional return type documents the result, and the compiler checks it (E0327). For a
**template**, it is the type of the body: a value type such as `bool` or `String<5>`, or
`Query<T>`:

```yql
fn is_long(ms: i64) -> bool = ms > 300000;
fn albums_of(artist: i64) -> Query<Album> = Music.Album.where(.ArtistId == artist);

albums_of(1).select(.Title)!;
Music.Track.where(is_long(.Milliseconds)).select(.Name)!;
```

For an **exported** function, it describes the rows:

| Annotation | Means |
|---|---|
| `-> Track` | many rows with exactly the columns (names and types) of `Track` |
| `-> Track?` | at most one row (`.first()`) with exactly the columns of `Track` |
| `-> String<200>` | many rows of one non-null value column |
| `-> String<220>?` | one value column whose value may be missing: there may be no row (`.first()`), or the column is nullable, or both |

```yql
--- One track by id.
fn track_by_id(id: i64) -> Track? = Music.Track.where(.TrackId == id).all_cols().first()!;

--- The composer of a track, if there is one.
fn composer(id: i64) -> String<220>? = Music.Track.where(.TrackId == id).select(.Composer).first()!;

--- All track names of an album.
fn names(album: i64) -> String<200> = Music.Track.where((.AlbumId ?? 0) == album).select(.Name)!;
```

Some queries return **exactly one row**, so their kind is `:one` and the annotation has no `?`:
an aggregate without `.group_by(...)` (one row even when nothing matches, e.g. a count of 0), and
an insert of one record with `.returning(...)` (§14.10).

```yql
--- How many invoices a customer has.
fn invoice_count(customer: i64) -> i64 = Music.Invoice.where(.CustomerId == customer).select(count() as n)!;
```

The `?` must match: `-> Track?` without `.first()`, or `-> Track` with it, is E0327, and so is a
return type on a write without `.returning(...)`. When a single value column doesn't match, the
error suggests the right annotation.

### 13.6 Scope, recursion and limits

- A function sees only items defined above it. Calling a later function is E0203, and a function
  cannot call itself; recursion is impossible by construction.
- Parameter names must be distinct (E0205). A parameter, local alias or lambda parameter with the
  same name as a top-level item raises `shadowed_binding`.
- A function named like a built-in one (`days`, `round`, `count` …) would take over every call by
  that name in the file, so it raises the deny-by-default lint `shadowed_builtin`. Rename it, or
  write `#allow(shadowed_builtin, "<why>")` on it to say that is what you want.
- Templates are copied where they are called, like aliases, so the same limits apply: at most
  32 levels of nesting (E0322) and at most 100,000 expression nodes per statement (E0330).
- A template that is never called raises `unused_fn`. Like an alias, its body is only checked
  where it is used.

### 13.7 Record types

A `Query<Track>` parameter takes queries over the table `Track`. To write a template for rows of
another shape, such as a join or a projection, name the shape with `type`:

```yql
type TrackAlbum = { Name: String<200>, album: String<160> };

fn long_named(q: Query<TrackAlbum>) -> Query<TrackAlbum> = q.where(.Name.len() > 60);

long_named(Music.Track.all_rows().join(Music.Album).select(.Track.Name, .Album.Title as album))
  .order_by(.Name)
  .select(.Name, .album)!;
```

```sql
-- -O1 merges the argument into the query (§17.5); at -O0 it is a CTE named "long_named(q)"
SELECT "Track"."Name", "Album"."Title" AS "album" FROM "Track"
  JOIN "Album" ON "Track"."AlbumId" = "Album"."AlbumId"
  WHERE length("Track"."Name") > 60 ORDER BY "Track"."Name";
```

A record type lists field names and their types. It is **structural**: any query fits whose
output columns have exactly these names, in any order, with types that fit the fields the way a
function argument fits its parameter: a `String<100>` fits a `String<200>` field, and a `T` fits a
`T?`. A missing or extra column, or one of the wrong type, is E0301 and names the column.

The argument of a `Query<X>` parameter is a **finished** query, like the body of a `let`: it
chooses its rows (`.where(...)` or `.all_rows()`, E0304 otherwise) and its columns (`.select(...)`
or `.all_cols()`). It becomes a CTE, so the template's body sees exactly the record's columns with
the record's types, and like a `let` it cannot depend on the row of a query around the call
(E0356).

Exported functions can use a record as their return type, with `-> X` for many rows and `-> X?`
for at most one. The columns are checked against the fields (E0327), and the manifest names the
type (§17.4):

```yql
type TrackAlbum = { Name: String<200>, album: String<160> };

--- One track with its album.
fn track_with_album(id: i64) -> TrackAlbum? = Music.Track.join(Music.Album)
  .where(.Track.TrackId == id)
  .select(.Track.Name, .Album.Title as album)
  .first()!;
```

```text
{ "name": "track_with_album", "kind": "one", …,
  "columns": [ { "name": "Name", "type": "String<200>", … }, { "name": "album", "type": "String<160>", … } ],
  "type": "TrackAlbum" }
```

Rules for `type`:

- Types are top-level items, defined before they are used, and can be imported with `use` (§3.6).
- A record describes rows, not values: a parameter `x: TrackAlbum` is E0208 (write
  `Query<TrackAlbum>`), and so is a field whose type is a query, or a record without fields.
- A field name may appear once (E0205), and a type may not have the name of a table (E0346),
  because `Query<Track>` would become ambiguous.
- A type that is never used raises `unused_type`.

```yql error=E0346
type Track = { Name: String<200> };
Music.Track.where(.TrackId == 1).select(.Name)!;
```

---

## 14. Changing Data

Reading data is half the story. This chapter covers the statements that change it, and the
checks that make sure a write does exactly what it says. A write is more dangerous than a read:
it cannot be undone by running another query, so YQL applies the same safety rules as for reads,
plus a count of the rows it would touch before it runs (§14.8).

### 14.1 Inserting rows

`.insert(...)` is called directly on a table (or on an alias of a bare table). It takes a
**record**, `{ Column: value, … }`:

```yql
Music.Genre.insert({ GenreId: 30, Name: "Synthwave" })!;
```

```sql
INSERT INTO "Genre" ("GenreId", "Name") VALUES (30, 'Synthwave');
```

Every field is checked against the table:

- the column must exist (E0202, with did-you-mean), be set only once (E0205), and be writable:
  not a generated column (E0337) and not in a view (E0336);
- the value must have the column's exact type (E0301);
- NULL, or a nullable value, is only allowed where the column is nullable (E0302);
- a string must fit the column's length (E0303).

A column that is `NOT NULL` and has no default must be given a value:

```yql error=E0333
Music.Album.insert({ AlbumId: 9999 })!;
```

```text
error[E0333]: missing values for `Title`, `ArtistId`
 --> app.yql:8:20
  |
8 | Music.Album.insert({ AlbumId: 9999 })!;
  |                    ^^^^^^^^^^^^^^^^^ `Album` requires these columns
  |
  = note: these columns are NOT NULL and have no default
```

An `INTEGER PRIMARY KEY` is SQLite's row id and is filled in automatically, so it may be left out:

```yql
Music.Genre.insert({ Name: "Synthwave" })!;
```

A list of records inserts several rows in one statement. Every record must set the same columns
(E0334), in any order, and the list must not be empty (E0318):

```yql
Music.Genre.insert([{ GenreId: 31, Name: "Lo-fi" }, { GenreId: 32, Name: "Chiptune" }])!;
```

To copy rows, pass a query. Its output columns are matched to the table's columns **by
name**, so rename with `as` where needed. The same type, nullability and length rules apply to
every column:

```yql
Music.Genre.insert(Music.MediaType.where(.MediaTypeId < 3).select(.MediaTypeId + 100 as GenreId, .Name))!;
```

```sql
INSERT INTO "Genre" ("GenreId", "Name")
  SELECT CASE WHEN (typeof(("MediaType"."MediaTypeId" + 100)) = 'integer') THEN ("MediaType"."MediaTypeId" + 100)
              ELSE json_extract('{}', 'yqlc: integer overflow') END AS "GenreId", "MediaType"."Name"
  FROM "MediaType" WHERE "MediaType"."MediaTypeId" < 3;
```

### 14.2 Updating rows

`.update(...)` takes a record of new values. Values may use the current row:

```yql
Music.Track.where(.TrackId == 5).update({ Name: "Remastered", Milliseconds: .Milliseconds + 1000 })!;
```

```sql
UPDATE "Track" SET "Name" = 'Remastered',
  "Milliseconds" = CASE WHEN (typeof(("Track"."Milliseconds" + 1000)) = 'integer') THEN ("Track"."Milliseconds" + 1000)
                        ELSE json_extract('{}', 'yqlc: integer overflow') END
  WHERE "Track"."TrackId" = 5;
```

Like every statement that touches rows, an update without `.where(...)` must say `.all_rows()`
(chapter 4):

```yql error=E0304
Music.Track.update({ Composer: null })!;
```

**Reading other tables for each row.** `.update(r => { … })` names the row being updated, so a
subquery in a value can refer to it. Each album's title with its number of tracks:

```yql
Music.Album.where(.AlbumId < 4).update(a => {
    Title: (a.Title ++ " (" ++ String(Music.Track.where(.AlbumId.is(a.AlbumId)).select(count() as n)) ++ ")").truncate(160),
})!;
```

The subquery is correlated, like one in a `.where` (§9.7): it must return one value (E0355), and a
value that may be missing, such as `.first()` or `sum` over no rows, is nullable and needs `??`
before it goes into a NOT NULL column. It may not read the table being updated (E0356): SQLite
changes one row at a time, so a later row's subquery would see the rows already changed.

An update works on the rows of **one** table, chosen by `.where(...)` or `.all_rows()`. It cannot
be combined with joins, grouping, projection, ordering or limits (E0332), and after it only
`.returning(...)` may follow. An empty record (`{}`) is E0332 too. Changing a primary key raises
`update_pk`, because other rows may refer to it.

### 14.3 Strings must fit

Every string written to a bounded column must provably fit. A longer `String<N>`, or an unbounded
`String`, needs an explicit cut:

```yql error=E0303
Music.Track.where(.TrackId == 5).update({ Name: .Name ++ " (live)" })!;
```

```yql
Music.Track.where(.TrackId == 5).update({ Name: (.Name ++ " (live)").truncate(200) })!;
```

SQLite would store the longer value without complaint, and other databases would reject it or
cut it silently. Making the cut explicit puts the decision in the code, where it can be reviewed.

### 14.4 Deleting rows

```yql
Music.InvoiceLine.where(.InvoiceLineId == 1).delete()!;
```

```yql error=E0304
Music.InvoiceLine.delete()!;
```

Deletes follow the same shape rules as updates. The database still enforces its own constraints:
deleting a track that invoices refer to fails when SQLite's foreign keys are enabled, just as it
would without YQL.

### 14.5 Getting rows back

`.returning(...)` lists columns to return from the rows that were written, just like `.select(...)`
(but without aggregates). It may follow any write, and is emitted with unqualified column names:

```yql
Music.Genre.insert({ Name: "Ambient" }).returning(.GenreId)!;
Music.Genre.where(.GenreId == 25).delete().returning(.GenreId, .Name)!;
```

```sql
INSERT INTO "Genre" ("Name") VALUES ('Ambient') RETURNING "GenreId";
DELETE FROM "Genre" WHERE "Genre"."GenreId" = 25 RETURNING "GenreId", "Name";
```

### 14.6 Upserts

When an insert collides with an existing row on a primary key or unique constraint,
`.on_conflict(...)` decides what happens. `.update(...)` changes the existing row (`.Col` refers
to its current values), and `.ignore()` keeps it unchanged:

```yql
Music.Genre.insert({ GenreId: 1, Name: "Rock" }).on_conflict(.GenreId).update({ Name: "Rock" })!;
Music.Genre.insert({ GenreId: 2, Name: "Jazz" }).on_conflict(.GenreId).ignore()!;
```

```sql
INSERT INTO "Genre" ("GenreId", "Name") VALUES (1, 'Rock') ON CONFLICT ("GenreId") DO UPDATE SET "Name" = 'Rock';
INSERT INTO "Genre" ("GenreId", "Name") VALUES (2, 'Jazz') ON CONFLICT ("GenreId") DO NOTHING;
```

To combine the existing row with the one you tried to insert, name both: in
`.update((old, new) => { … })`, `old` is the row already stored and `new` the one that collided
(SQLite's `excluded`). Keeping both names, for example:

```yql
Music.Genre.insert({ GenreId: 1, Name: "Rock" }).on_conflict(.GenreId).update((old, new) => {
    Name: ((old.Name ?? "") ++ " / " ++ (new.Name ?? "")).truncate(120),
})!;
```

With two rows a bare `.Name` would be ambiguous (E0323). One parameter, `old => { … }`, names only
the existing row, like `.Col`.

The conflict target must be exactly the columns of the primary key or of a unique constraint or
index, in any order (E0335). Partial unique indexes don't count. Only those columns can conflict,
so any other target would never trigger. `.on_conflict` must be followed by `.update({...})` or
`.ignore()` (E0332) and may be followed by `.returning(...)`.

### 14.7 Transactions

A transaction runs several statements as one unit: either all of them take effect or none do.

```yql
Music.tx {
  Music.Genre.insert({ GenreId: 40, Name: "New" })!;
  Music.Track.where(.TrackId == 1).update({ GenreId: 40 })!;
}
```

```sql
-- transaction
BEGIN;
-- statement 1
INSERT INTO "Genre" ("GenreId", "Name") VALUES (40, 'New');
-- statement 2
UPDATE "Track" SET "GenreId" = 40 WHERE "Track"."TrackId" = 1;
COMMIT;
```

The rules:

- every statement inside must be fired (E0105), and must run on the transaction's database
  (E0204);
- a transaction may not be empty (E0105) or nested, and may not contain aliases, functions or
  directives; define those above it (E0101);
- `tx` blocks are top-level items; they can't appear inside a function.

A delete inside a transaction raises `delete_without_returning_in_tx` unless it has
`.returning(...)`, so the caller can see what was removed:

```yql
Music.tx {
  Music.Track.where((.GenreId ?? 0) == 25).update({ GenreId: null })!;
  Music.Genre.where(.GenreId == 25).delete().returning(.GenreId, .Name)!;
}
```

### 14.8 Knowing the impact before you run

For every update, delete and `insert(query)`, yqlc counts at compile time how many rows the
statement would touch. It uses read-only `COUNT(*)` queries, so it never changes anything, and
reports the result as an `info` diagnostic:

```text
info[impact]: this delete affects 3 rows of `Track`
 --> app.yql:4:1
  |
4 | Music.Track.where((.AlbumId ?? 0) == 3).delete()!;
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ 3 of 3503 rows (0.1%)
```

`info` never fails the build. To set limits, use **thresholds**: `rows` is an absolute number of
rows, and `ratio` a share of the table's current rows, between 0 and 1. A `#warn` threshold turns
the count into a warning (which fails the build by default), and `#deny` into an error:

```text
#warn rows > 100;       -- more than 100 rows: a warning
#deny ratio > 0.5;      -- more than half the table: an error
```

```text
warning[impact]: this update affects 1069 rows of `Track`
 --> app.yql:5:1
  |
5 | Music.Track.where(.Milliseconds > 300000).update({ Composer: null })!;
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ 1069 of 3503 rows (30.5%)
  |
  = note: exceeds `#warn rows > 100`
  = help: narrow the `.where(...)`, or raise the threshold if this is intended
```

Details worth knowing:

- Thresholds are file-wide, wherever they appear. `rows` takes a whole number, `ratio` a number
  from 0 to 1 (E0338 otherwise). Inserts only use `rows`; for them the message says how many rows
  are added.
- Only the script's statements are counted. Exported functions are never counted, even without
  parameters: they run later, against whatever the data is then. Plain inserts of records are
  not counted either.
- A count that takes longer than five seconds is stopped, and a count that fails is reported as an
  `info` with the reason. Counts see the database as it is at compile time, not as earlier
  statements in the same file would leave it.
- Counting is on by default for SQLite files. `#impact off;` turns it off and `#impact on;` turns it
  on; `#impact` may appear once per file (E0338). For server databases, counting will be opt-in.

A statement that intentionally touches many rows can be exempted from the thresholds, with a
reason like every `#allow`. Its count is still reported as `info`:

```yql
#warn rows > 100;

#allow(impact, "yearly archive job")
Music.Track.where(.Milliseconds > 300000).update({ Composer: null })!;
```

### 14.9 Secrets

Writing a string literal or a parameter into a column whose name contains `password`, `passwd`,
`pwd`, `secret`, `token`, `api_key` or `apikey` (in any letter case) is an error by default
(`plaintext_secret`): credentials should be hashed before they reach the database. The check
follows values through `.truncate`, string methods, conversions, `++` and `??`, and it also
checks `insert(query)` and upserts. If the value already is a hash, say so:

```text
#allow(plaintext_secret, "the application stores an Argon2 hash")
fn set_password(id: i64, hash: String) = DB.Users.where(.id == id).update({ password_hash: hash })!;
```

(Chinook has no such column, so this example uses a hypothetical `Users` table.)

### 14.10 Exported writes

Writes can be exported like queries (§13.2). Their kind in the output and manifest tells the
host what to expect:

| Statement | Kind |
|---|---|
| insert | `:exec` |
| update, delete | `:execrows` (the host usually wants the number of affected rows) |
| insert of one record with `.returning(...)` | `:one` |
| any other write with `.returning(...)` | `:many` |

```yql
--- Renames a genre.
fn rename_genre(id: i64, name: String) = Music.Genre.where(.GenreId == id).update({ Name: name.truncate(120) })!;

--- Adds a genre and returns its id.
fn add_genre(name: String) -> i64 = Music.Genre.insert({ Name: name.truncate(120) }).returning(.GenreId)!;
```

```sql
-- name: rename_genre :execrows
-- params: ?1 id i64, ?2 name String
UPDATE "Genre" SET "Name" = substr(CASE WHEN typeof(?2) = 'text' AND instr(CAST(?2 AS BLOB), x'00') = 0 THEN ?2 ELSE json_extract(…) END, 1, 120)
  WHERE "Genre"."GenreId" = CASE WHEN typeof(?1) = 'integer' THEN ?1 ELSE json_extract(…) END;

-- name: add_genre :one
-- params: ?1 name String
INSERT INTO "Genre" ("Name")
  VALUES (substr(CASE WHEN typeof(?1) = 'text' AND instr(CAST(?1 AS BLOB), x'00') = 0 THEN ?1 ELSE json_extract(…) END, 1, 120))
  RETURNING "GenreId";
```

The `json_extract(…)` parts are the error branches of the parameter checks (§18.5).

Inserting one record returns **exactly** one row (or fails with an error), so its return
annotation has no `?`: `-> i64`, or `-> Genre` when it returns every column. With
`.on_conflict(...).ignore()` the insert may be skipped, so the result is "at most one row" and the
annotation ends in `?`, like `.first()` (§13.5).

---

## 15. Changing the Schema

The compiler reads your tables from the database, but a script can also change them: create a
table, add or rename a column, drop what is no longer needed. Schema changes are checked like
everything else, and they take effect **in order**: every later statement of the file sees the new
shape, and earlier ones never do.

### 15.1 Creating a table

```yql
Music.create table Review {
    id: i64 @pk @auto,
    track: i64 @ref(Music.Track.TrackId) @on_delete(cascade),
    stars: i64,
    title: String<80>,
    body: String?,
    verified: bool = false,
    created: DateTime = now(),
    @index(track, stars),
}!;

Music.Review.insert({ track: 1, stars: 5, title: "A classic" })!;
```

```sql
CREATE TABLE "Review" (
  "id" INTEGER PRIMARY KEY,
  "track" INTEGER NOT NULL CHECK (typeof("track") = 'integer') REFERENCES "Track" ("TrackId") ON DELETE CASCADE,
  "stars" INTEGER NOT NULL CHECK (typeof("stars") = 'integer'),
  "title" VARCHAR(80) NOT NULL CHECK (typeof("title") = 'text') CHECK (length("title") <= 80)
    CHECK (instr(CAST("title" AS BLOB), x'00') = 0),
  "body" TEXT CHECK (typeof("body") IN ('text', 'null')) CHECK (instr(CAST("body" AS BLOB), x'00') = 0),
  "verified" BOOLEAN NOT NULL DEFAULT 0 CHECK ("verified" IN (0, 1)),
  "created" DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
    CHECK ("created" IS datetime("created")
           OR ("created" IS strftime('%Y-%m-%d %H:%M:%f', "created") AND "created" NOT GLOB '*.000'))
    CHECK ("created" GLOB '[0-9][0-9][0-9][0-9]-*')
);
CREATE INDEX "Review_track_stars_idx" ON "Review" ("track", "stars");
```

A column is `name: Type`, then attributes, then an optional default. Columns are NOT NULL unless
the type ends in `?`. The insert right after the `create table` already sees `Review`: it may
leave out `id` (filled in by the database), `verified` and `created` (they have defaults) and
`body` (nullable), but not `title`.

Each YQL type gets a declared type that reads back as the same YQL type the next time the
compiler looks at the database. SQLite itself checks almost none of them: a column declared
`INTEGER` stores the text `'abc'` without complaint. So yqlc adds **CHECK constraints** that make
the column hold exactly what its type says: an `i64` is always an integer, a `String<N>` is text of
at most N characters, a `bool` is always 0 or 1, and a `Date`, `Time` or `DateTime` is always text
in the canonical format (`CHECK ("d" IS date("d"))`) with a four-digit year
(`CHECK ("d" GLOB '[0-9][0-9][0-9][0-9]-*')`; SQLite can also write negative years), so the date
functions of §8.10 never return NULL on it. A `DateTime` with fractional seconds may not end in
`.000`: SQLite does not write a zero fraction, and two spellings of one moment would compare
unequal. Text columns, and `Uuid` and `Json` columns, also refuse the NUL character, at which
SQLite's `length()` stops counting; a `Json` column is declared `JSON TEXT`, so a JSON number stays
text. A nullable column accepts NULL as well (`typeof(x) IN ('integer', 'null')`). This holds
even when another program writes to the table, and it is why reading the table needs no runtime
checks (§18.5).

| YQL | Declared as | With the CHECK |
|---|---|---|
| `i64` | `INTEGER` (`BIGINT` for a primary key without `@auto`) | `typeof(x) = 'integer'` |
| `f64` | `REAL` | `typeof(x) = 'real'` |
| `Decimal` | `NUMERIC` | `typeof(x) IN ('integer', 'real')` |
| `bool` | `BOOLEAN` | `x IN (0, 1)` |
| `String<N>` | `VARCHAR(N)` | `typeof(x) = 'text'`, `length(x) <= N`, no NUL |
| `String` | `TEXT` | `typeof(x) = 'text'`, no NUL |
| `Date`, `Time`, `DateTime` | `DATE`, `TIME`, `DATETIME` | `x IS date(x)`, `x IS time(x) OR …`, `x IS datetime(x) OR …` (no `.000` fraction); dates also `x GLOB '[0-9][0-9][0-9][0-9]-*'` |
| `Bytes` | `BLOB` | `typeof(x) = 'blob'` |
| `Uuid` | `UUID` | `typeof(x) = 'text'`, no NUL, `x GLOB '<lowercase 8-4-4-4-12 hex>'` |
| `Json` | `JSON TEXT` | `typeof(x) = 'text'`, no NUL, `json_valid(x)` |

The `@auto` primary key needs no CHECK: it is SQLite's rowid, which is always an integer.

SQLite has no 32-bit integers, so an `i32` column is E0347 (with a fix to `i64`).

**Defaults** (`= value`) are constants of the column's type, such as `0`, `"none"`, `false`,
`0.5d` or `date"2024-01-01"`, or `now()` for a `DateTime` and `today()` for a `Date`. `= null`
is allowed on a nullable column.

A table whose name is already taken is E0346. The database knows the name, so there is no
"create if missing": a script that silently skipped a create could leave an older table with a
different shape in place.

```yql error=E0346
Music.create table Genre { id: i64 @pk @auto }!;
```

### 15.2 Keys and references

| Attribute | On | Meaning |
|---|---|---|
| `@pk` | a column | the primary key |
| `@auto` | an `i64 @pk` column | filled in by the database on insert |
| `@unique` | a column | no two rows have the same value |
| `@ref(Db.Table.Col)` | a column | a foreign key |
| `@on_delete(action)`, `@on_update(action)` | a `@ref` column | `cascade`, `restrict`, `set_null` or `no_action` |
| `@pk(a, b)` | the table | a primary key of several columns |
| `@unique(a, b)` | the table | a unique combination of columns |
| `@index(a, b)` | the table | an index, named `Table_a_b_idx` |
| `@strict` | the table | a STRICT table: SQLite itself checks every column's type |

`@strict` makes SQLite refuse a value of the wrong type in any column, for every program that
writes the table, not only yours. YQL declares each column with one of the few types a STRICT table
allows and writes the YQL type next to it where that is not enough (`"day" TEXT /* yqlc: Date */`),
so the table reads back with the same types.

A table has one primary key, and its columns cannot be nullable. `@auto` makes the column
SQLite's `INTEGER PRIMARY KEY`, which is the fastest key there is. After the newest row is
deleted, its id can be given out again. An `i64 @pk` without `@auto` must be given in every insert.

```yql
Music.create table Follow {
    follower: i64 @ref(Music.Customer.CustomerId) @on_delete(cascade),
    artist: i64 @ref(Music.Artist.ArtistId) @on_delete(cascade),
    since: Date = today(),
    @pk(follower, artist),
}!;
```

A reference must point at a primary key or a unique column of the same type (E0347): otherwise one
value could match several rows, and SQLite would reject every write to the table. The actions are
`cascade`, `restrict`, `set_null`, `set_default` and `no_action`. `set_null` needs a nullable
column, and `set_default` a column with a default (`shelf: i64 @ref(…) @on_delete(set_default) = 1`). A column may refer to its own table, for trees such as categories with
a parent:

```yql
Music.create table Category {
    id: i64 @pk @auto,
    name: String<40> @unique,
    parent: i64? @ref(Music.Category.id) @on_delete(set_null),
}!;
```

SQLite checks foreign keys only on connections that turn them on with
`PRAGMA foreign_keys = ON;`, which most drivers leave off by default.

### 15.3 Changing a table

```yql
Music.Track.add_column(rating: i64? = null)!;
Music.Track.add_column(featured: bool = false)!;
Music.Track.rename_column(.Composer, "Writer")!;
Music.Track.add_index(.rating)!;

Music.Track.where(.featured && .Writer.is_some()).select(.Name, .Writer, .rating)!;
```

```sql
ALTER TABLE "Track" ADD COLUMN "rating" INTEGER DEFAULT NULL CHECK (typeof("rating") IN ('integer', 'null'));
ALTER TABLE "Track" ADD COLUMN "featured" BOOLEAN NOT NULL DEFAULT 0 CHECK ("featured" IN (0, 1));
ALTER TABLE "Track" RENAME COLUMN "Composer" TO "Writer";
CREATE INDEX "Track_rating_idx" ON "Track" ("rating");
SELECT "Track"."Name", "Track"."Writer", "Track"."rating" FROM "Track" WHERE "Track"."featured" AND ("Track"."Writer" IS NOT NULL);
```

- `.add_column(name: Type @attr = default)` takes a column definition like `create table`. The
  table already has rows, so a NOT NULL column needs a default (E0347). SQLite cannot add a
  primary-key or unique column, give an added column a `now()` default, or add a foreign key
  with a non-NULL default.
- `.rename_column(.Old, "New")` renames a column. Indexes, foreign keys (also those of other
  tables), views and triggers follow the new name.
- `.drop_column(.Col)` removes a column and its data. A column that is part of a key, indexed, a
  foreign key or referred to by another table cannot be dropped (E0348), and neither can a
  table's only column.
- `.rename("New")` renames the table. Foreign keys of other tables follow it; the old name is
  unknown afterwards (E0201), and a `let` or view that read the table is stale (E0350).
- `.add_index(.A, .B)` adds an index named `Table_A_B_idx` (with `_2`, `_3` … added if that name
  is taken), or the name you give with `name:`: `.add_index(.A, name: "by_a")`. An index on columns that already have one (a key, a unique column or an earlier
  index) is E0346.

An added column gets the same CHECK constraints as in `create table`, so it is read without runtime
checks even though the rest of Chinook's `Track` is not (§18.5).

These apply to a table, not to a query: they cannot be combined with `.where(...)`, `.select(...)`
or a join (E0332), nothing may follow them, and `.all_rows()` before them is redundant (E0306).
Names compare like SQLite compares them, ignoring letter case, so a new column `name` collides
with an existing `Name`.

To see what the database holds, read SQLite's catalog: `Music.sqlite_schema` (and
`Music.sqlite_temp_schema`) is a read-only table with the columns `type`, `name`, `tbl_name`,
`rootpage` and `sql`:

```yql
Music.sqlite_schema.where(.type == "trigger").select(.name, .tbl_name as on_table).order_by(.name)!;
```

`Music.table_info(name)` lists the columns of a table or view, one row each (`cid`, `name`, `type`,
`notnull`, `dflt_value`, `pk`). The name can come from another query, so this counts the columns
of every view:

```yql
Music.sqlite_schema.where(.type == "view")
    .select(s => (s.name, Music.table_info(s.name).all_rows().select(count() as n) as columns))!;
```

### 15.4 Removing rows and tables

```yql
Music.tx {
    Music.PlaylistTrack.all_rows().drop()!;
    Music.Playlist.all_rows().truncate()!;
}
```

`.truncate()` deletes every row and keeps the table (SQLite has no `TRUNCATE`; it becomes a
`DELETE` without a filter, which SQLite empties quickly). `.drop()` removes the table. Both
remove every row, so both need `.all_rows()` (E0304), and neither can be filtered (E0332): to
remove some rows, use `.where(...).delete()`.

A table that other tables refer to cannot be dropped or truncated (E0348), because their rows
would point at nothing. Above, `PlaylistTrack` refers to `Playlist`, so it goes first. To keep
both tables, truncate the referring one first (and insert nothing into it before the second
truncate): then the other can be truncated too, but not dropped, because the reference itself still
exists. References declared `@on_delete(cascade)` or `set_null` follow a truncate on their own.

Like deletes, both get a row count before you run anything (§14.8), and they count against
`#warn` / `#deny` thresholds. Counts are taken on the database as it is *before* the script. So a
write that uses a table the script already changed is not counted: an `info` says so, and when
thresholds are set it is a warning, because they cannot be checked (`#allow(impact, "reason")`
exempts it). Writes to a table the script created are simply not counted.

`.drop()`, `.truncate()` and `.drop_column(...)` destroy data, so they raise `drop_in_script`
outside a transaction: inside `Db.tx { … }`, a later failure undoes them.

```yql error=drop_in_script
Music.PlaylistTrack.all_rows().truncate()!;
```

### 15.5 Checked by SQLite before you run it

Some mistakes only the database can see: a view or a trigger that uses the column you drop, or a
name that is already used by an index. So yqlc makes an empty copy of the database's schema in
memory, with no rows, and runs the file's schema changes there in order. If SQLite rejects one,
the build fails with E0504. The database file is never changed.

SQLite allows a few changes that leave something broken, such as dropping a table that a view
reads or a column that a trigger uses. The view or trigger would only fail later, when used. yqlc
checks every view and trigger after each change, and if one is still broken after the file's last
change, reports E0504 at the change that broke it. Dropping a table and creating it again further
down the file is fine.

### 15.6 Changes and what was checked before them

Each statement is checked against the schema at its position in the file. A `let` (§12.1) is
checked where it is defined, and SQLite rewrites views when the tables below them change. So a
`let` or view that reads a table whose column is later renamed or dropped (or that is dropped)
cannot be used after that change (E0350): its SQL would still use the old shape.

```yql error=E0350
let names = Music.Genre.all_rows().select(.Name);
Music.Genre.rename_column(.Name, "Title")!;
names.all_rows().all_cols()!;
```

Define the `let` after the change instead. Templates and aliases are checked where they are used,
so they always see the current shape.

**Exported functions run after the script**, so they are checked against the schema the script
leaves behind: a function may use a table the script creates further down, and must use the new
name of a renamed column.

```yql
--- The reviews of a track.
fn reviews(track: i64) = Music.Review.where(.track == track).select(.stars, .title)!;

Music.create table Review {
    id: i64 @pk @auto,
    track: i64 @ref(Music.Track.TrackId),
    stars: i64,
    title: String<80>,
}!;
```

### 15.7 Where schema changes may appear

Schema changes are statements of the script, at the top level or inside `Db.tx { … }`. An
exported fn is a prepared statement that the application runs many times, so it cannot be a
schema change (E0349):

```yql error=E0349
fn reset() = Music.PlaylistTrack.all_rows().truncate()!;
```

A schema change is not a query either: it cannot be used in a `let`, a subquery or an insert
(E0312).

### 15.8 Triggers

A **trigger** is a set of statements that the database runs by itself whenever rows of a table
are inserted, updated or deleted. You build one like a query, from the table, and name it with
`let trigger`. Like `let view`, it belongs to the database, so it is fired:

```yql
Music.create table TrackLog { id: i64 @pk @auto, what: String<20>, track: i64 }!;

let trigger log_new_track = Music.Track.after_insert().run(new => {
    Music.TrackLog.insert({ what: "added", track: new.TrackId })!;
})!;
```

```sql
CREATE TRIGGER "log_new_track" AFTER INSERT ON "Track" FOR EACH ROW BEGIN INSERT INTO "TrackLog" ("what", "track") VALUES ('added', "NEW"."TrackId"); END;
```

The chain says when the trigger runs, for which rows, and what it does:

| Part | Choices | Meaning |
|---|---|---|
| timing | `.before_insert()`, `.after_insert()`, … | on a table: run before or after each row is written |
| | `.instead_of_insert()`, … | on a view: run in place of the write (§15.9) |
| columns | `.after_update(.Name, .Composer)` | only updates that set one of these columns |
| condition | `.when(old => old.UnitPrice > 1d)` | optional: only for rows where it is true |
| body | `.run(new => { … })` | the statements, each fired with `!` |

The lambdas name the rows, the way `(t, a) =>` names the tables of a join. An insert gives one
row, the one being stored (`new => …`); a delete gives the one being removed (`old => …`); an
update gives both, before and after (`(old, new) => …`). A wrong number of rows is E0329. The
names are yours; `old` and `new` are only the custom. The rows have the table's columns, with
their types, and their values are checked at run time like any other read (§18.5), so a trigger
never copies a value that is not what its column claims. Before a row is stored, SQLite has not
checked its constraints yet, so in `before` triggers yqlc assumes nothing about `new` beyond its
type. One value does not exist yet in a `before_insert` trigger: the new row's id (an
`@pk @auto` column), which the database chooses when it stores the row. Reading it there is
E0358; an `after_insert` trigger sees it.

The body is one or more fired statements. Each is an ordinary insert, update or delete on the
same database, checked by every rule of this book (a `.delete()` still needs its `.where` or
`.all_rows()`). What a trigger cannot hold: a query (its rows would go nowhere), `.returning`, a
schema change, and a `let` (SQLite has no `WITH` inside triggers; use an `alias`).

One more statement exists only here: **`fail("message")!;`** makes the write that fired the
trigger fail. With a `before` timing, that stops the write:

```yql
let trigger keep_invoices = Music.Invoice.before_delete()
    .when(old => old.Total > 0d)
    .run(old => { fail("paid invoices are kept")!; })!;
```

Any `DELETE` of a paid invoice now fails with `yqlc: paid invoices are kept`, whoever runs it.

**`skip()!;`** quietly keeps the row from being written instead, and ends the trigger. It only
makes sense before the write, so it is allowed in `before_` and `instead_of_` triggers (E0358 in an
`after_` one).

**Branches.** `if c { … } else { … }` runs statements depending on the rows:

```yql
let trigger tidy_genres = Music.Genre.before_insert().run(new => {
    if new.Name.is_null() {
        skip()!;
    } else if new.Name.len() > 100 {
        fail("genre names are short")!;
    }
})!;
```

SQLite has no `IF` in triggers, so each statement gets its branch's condition (`… WHERE c`). The
condition is tested again for every statement, so it may read only the trigger's rows and
constants: a query in it is E0358. Tests narrow as in any `if` (§7.3): in the `else if` above,
`new.Name` is known not to be NULL. The `.when(...)` condition narrows the whole body the same way.

A trigger is dropped by its name, whether this file created it or the database already had it:

```yql
let trigger keep_invoices = Music.Invoice.before_delete()
    .when(old => old.Total > 0d)
    .run(old => { fail("paid invoices are kept")!; })!;

keep_invoices.drop()!;
```

Dropping a table or view removes its triggers with it. Two triggers of a database cannot have
the same name (E0346), and a `let trigger` name is one of the file's names, like an alias.

Two things to keep in mind. The row counts yqlc reports for a write (§14.8) count that
statement's own rows, not what triggers do because of it. And a trigger runs for every writer of
the database, not only for the statements in your YQL files; that is its point.

### 15.9 Hiding rows instead of deleting them

A view can be read but not written (E0336), because it holds no rows of its own. An
**`instead of`** trigger gives a write to a view a meaning, and that makes the view writable for
that event. The classic use is hiding rows instead of deleting them:

```yql
Music.Track.add_column(deleted_at: DateTime? = null)!;
let view live_tracks = Music.Track.where(.deleted_at.is_null()).select(.TrackId, .Name, .AlbumId)!;

let trigger hide_track = live_tracks.instead_of_delete().run(old => {
    Music.Track.where(.TrackId == old.TrackId).update({ deleted_at: now() })!;
})!;

let trigger keep_tracks = Music.Track.before_delete().run(old => {
    fail("tracks are hidden, not deleted")!;
})!;

live_tracks.where(.TrackId == 2).delete()!;
```

The application reads and deletes through `live_tracks`. The delete marks the track; the row
stays in `Track`, and a real `DELETE` on the table is refused. Exported functions can write
through the view too (`fn hide(id: i64) = Music.live_tracks.where(.TrackId == id).delete()!;`).

The rules for writing through a view:

- Each kind of write needs its own trigger: `.instead_of_insert()`, `.instead_of_update()`,
  `.instead_of_delete()`. Without it, the write is E0336, and the error shows the trigger to create.
  A trigger on a `let view` of the file names the view alone (`live_tracks.instead_of_delete()`).
- With `.instead_of_update(.Name)`, only `Name` can be updated through the view: SQLite would
  silently ignore any other column in the same update, so yqlc rejects it (E0336). A trigger
  without columns handles every column.
- An insert into a view cannot have `.on_conflict(...)`; decide in the trigger what a conflict
  does.
- A write through a view cannot have `.returning(...)`: the database would return the values
  given to the view, not what the trigger stored. Read the rows with a query afterwards.
- The database reports 0 changed rows for such a write, because the view itself has none.

### 15.10 Checks

**`@check(condition)`** adds a CHECK constraint: a condition every row must meet, enforced by the
database whoever writes to it. On a column it tests that column; after the columns it tests the
row:

```yql
Music.create table Booking {
    id: i64 @pk @auto,
    seats: i64 @check(.seats.between(1, 20)),
    first: i64,
    last: i64,
    note: String? @check(.note.len() > 0),
    @check(.first <= .last),
}!;
```

A column's check is about its values: on a nullable column such as `note`, NULL always passes. A
check is one row by itself, so it cannot read other tables, a parameter, or the current time
(E0347).

The compiler reads the CHECK constraints of every table, the ones you write and the ones the
database already has, and holds constant writes to them:

```yql error=E0360
Music.create table Booking { id: i64 @pk @auto, seats: i64 @check(.seats.between(1, 20)) }!;

Music.Booking.insert({ seats: 0 })!;
```

```text
error[E0360]: this row breaks a CHECK constraint of `Booking`
  = note: the constraint: CHECK (seats >= 1 AND seats <= 20)
```

Values known only when the statement runs are left to the database. Two rows of one insert with
the same key are caught as well (E0361).

Ranges are also why some arithmetic goes without a run-time check. SQLite turns an integer
overflow into a real number, so yqlc normally checks the result of integer arithmetic (§18.5).
When the ranges of the operands show that the result fits, the check would never fail, and it is
left out:

```yql
Music.create table Booking { id: i64 @pk @auto, seats: i64 @check(.seats.between(1, 20)), price: i64 }!;

Music.Booking.all_rows().select(.seats * 100 as cents, .seats * .price as total)!;
```

`.seats * 100` is at most 2000 and is written as it is; `.seats * .price` keeps its check, because
`price` is not bounded.

---

## 16. Diagnostics and Lints

### 16.1 Reading a diagnostic

Every diagnostic follows the same layout:

```text
error[E0302]: `String<220>?` may be NULL and cannot be used in a comparison   ← severity, code, summary
 --> app.yql:4:19                                                             ← file:line:column
  |
4 | Music.Track.where(.Composer == "AC/DC").select(.Name)!;
  |                   ^^^^^^^^^ this is `String<220>?`                       ← what, exactly
  |
  = note: NULL never compares equal to anything in SQL, …                    ← facts
  = help: provide a default for NULL                                         ← what to do
  |
4 | Music.Track.where((.Composer ?? "") == "AC/DC").select(.Name)!;           ← the fix, applied
  |                   ~~~~~~~~~~~~~~~~~
```

`^^^` marks the primary location and `---` secondary ones. In a suggested fix, `+++` marks
inserted text, `~~~` replaced text, and `---` removed text. When the problem is inside an alias or
a template, the snippet shows both the definition and the use (`in this use of alias …`).

There are three severities:

| Severity | Code | Fails the build |
|---|---|---|
| `error` | `Ennnn`, or a lint at level deny, or `impact` past a `#deny` threshold | yes |
| `warning` | a lint name, or `impact` past a `#warn` threshold | yes, unless `--allow-warnings` |
| `info` | `impact` | never |

The compiler reports **all** errors in one run. It recovers at the next `;` or `}`, and leaves out
follow-on errors caused by an earlier one. Names get did-you-mean suggestions everywhere, and a
difference only in letter case is always suggested:

```yql error=E0202
Music.Track.where(.trackid == 1).select(.Name)!;
```

`yqlc explain E0302` prints a longer explanation with examples. Appendix C lists every code.

### 16.2 Machine-readable diagnostics

`--format json` prints one JSON object per diagnostic and per line (JSON Lines) on standard error,
for editors and CI:

```text
{"severity":"error","code":"E0302","message":"`String<220>?` may be NULL and cannot be used in a comparison",
 "spans":[{"file":"app.yql","byte_start":152,"byte_end":161,"line_start":2,"column_start":19,"line_end":2,
           "column_end":28,"label":"this is `String<220>?`","primary":true}],
 "notes":["NULL never compares equal to anything in SQL, so rows would silently disappear or produce NULL"],
 "helps":[{"message":"provide a default for NULL","replacement":"(.Composer ?? \"\")","file":"app.yql",
           "byte_start":152,"byte_end":161,"line_start":2,"column_start":19,"line_end":2,"column_end":28,
           "applicability":"maybe-incorrect"},
          {"message":"or filter NULLs out first with `.is_some()`"}]}
```

(Shown wrapped here; each object is on one line.) `code` is the error code or lint name; `severity`
is `error`, `warning` or `info`. Lines and columns start at 1, byte offsets at 0, and `column_end`
and `byte_end` are exclusive. A help with a `replacement` is a suggested edit, with an
**applicability**:

- `machine-applicable`: certainly right, safe to apply automatically;
- `maybe-incorrect`: probably right, but a human should look (for example, choosing `0` as the
  default for NULL);
- `has-placeholders`: contains a placeholder such as `<condition>` that must be filled in.

A suggestion whose edit lies outside the statement being checked (inside a shared alias or
template) is never machine-applicable, because it would change every other use too.

### 16.3 Lints

Errors are rules of the language. **Lints** are checks for code that is legal but suspicious,
such as `count(x)` on a nullable column (which skips NULLs) or `==` on floating point. Each lint has
a name and a level:

- `allow`: silent;
- `warn`: reported as a warning, which by default **fails the build**;
- `deny`: reported as an error.

Warnings fail the build unless you pass `--allow-warnings`, so a clean build has no warnings at
all. A few lints are **denied** by default (`plaintext_secret`, `cross_join` and
`shadowed_builtin`). Pedantic lints, such as `missing_doc` on exported functions, are off unless you
pass `--pedantic` or write `#pedantic;` in the file. One lint does more than report:
`#allow(unenforced_types, "…")` also changes the generated SQL, by reading columns without their
runtime checks (§18.5). Appendix D lists every lint with an example.

Some lints look at the database itself. `unindexed_filter` (no part of a filter can use an index),
`unindexed_join` (no index on either join key) and `select_without_limit` (a whole table without
`.limit`) only fire on **large** tables, with more than 10,000 rows, counted like impact counts
(§14.8): on SQLite by default, never with `#impact off;`, and not for a table the file creates or
changes. The note says how many rows the table has.

Others catch work that does nothing:

```yql error=useless_outer_join
#allow(unenforced_types, "Chinook is trusted here")
Music.InvoiceLine.all_rows().left_join(Music.Invoice).select(.InvoiceLine.InvoiceLineId, .Invoice.Total ?? 0d as total)!;
```

```
warning[useless_outer_join]: every `InvoiceLine` row has a matching `Invoice`, so this `.left_join(...)` adds no row
  = note: `InvoiceLine.InvoiceId` is NOT NULL and references `Invoice.InvoiceId`
  = help: use `.join(...)`: the columns of `Invoice` are then not nullable
```

`unused_join` reports a joined table that nothing reads (it only drops or repeats rows), and
`unused_let_column` the columns of a `let` that no statement reads (`-O2` drops them from the SQL).

The always-on rules of the language (strict types, NULL handling, safety markers, injection safety)
are errors, not lints, and cannot be allowed.

### 16.4 Changing a lint's level

Lint attributes work like Rust's. With a `;` an attribute applies to the whole file, wherever it
appears. Without one, it applies to the next item: a statement, alias, function or transaction.
The item's attribute wins over a file-wide one:

```yql
#deny(float_equality);

#allow(cross_join, "both tables have a handful of rows")
alias pairs = Music.Genre.all_rows().cross_join(Music.MediaType);

pairs.select(.Genre.Name, .MediaType.Name as media)!;
```

- `#allow(lint, "reason")` silences a lint. The reason is **required** (E0701) and may not be
  blank. Reasons are copied into the manifest with their line numbers, so reviewers can audit
  every lint that was silenced. Lints that are denied by default can be allowed too.
- `#warn(lint)` and `#deny(lint)` set the level, and need no reason. `#warn(missing_doc);` turns on
  a single pedantic lint without `--pedantic`.
- An unknown lint name is E0702 (with did-you-mean), and an item attribute with nothing after it
  is E0703.
- Several attributes may precede one item.

Inside an alias or a template, lints follow the attributes on **that** alias or template, where
the code is written, not the attributes of the statement that uses it. An allow on the use site
does not silence a lint inside the definition:

```yql
#allow(float_equality, "milliseconds are whole numbers, so f64 is exact here")
alias exactly_one_second = f64(.Milliseconds) == 1000.0;

Music.Track.where(exactly_one_second).select(.Name)!;
```

Inside a trigger body or a `tx { … }` block, an attribute without `;` may precede a statement; it
applies to the whole trigger or block. A file-wide one (with `;`) there is E0703.

`#deny(...)` with parentheses is a lint level; `#deny rows > N;` without them is a threshold
(§14.8).

---

### 16.5 Strict mode

`#strict;` at the top of a file (or `--strict` on the command line) asks for the strictest
checking yqlc has:

- the pedantic lints are on, as warnings;
- the lints about wrong results, slow queries and unsafe writes become **errors**, which
  `--allow-warnings` does not relax: `implicit_order`, `select_without_limit`, the index lints,
  `float_equality`, `float_money`, `inexact_decimal`, `count_nullable`, `like_param`, `raw_sql`,
  `drop_in_script`, `update_pk`, `self_assignment`, `redundant_query`, and the others listed in
  `yqlc explain` for each lint.

```yql error=implicit_order
#strict;
#allow(unenforced_types, "Chinook is trusted here");

Music.Track.where(.Milliseconds > 300000).select(.Name).limit(10)!;
```

```text
error[implicit_order]: `.limit` without `.order_by`
```

Style lints and unused names stay warnings. An exception is still written down with its reason,
which is the point: a strict file says why every rule it bends is bent.

```yql
#strict;
#allow(unenforced_types, "Chinook is trusted here");

alias long_track = .Milliseconds > 300000;
alias page_size = 10;

Music.Track.where(long_track).order_by(.Milliseconds.desc(), .TrackId).select(.Name).limit(page_size)!;
```

The manifest records `"strict": true`, so a build pipeline can require it. See
`examples/51_strict.yql`.


### 16.6 Leftovers

Three lints catch code that does nothing, usually left behind by an edit. Parentheses that group
nothing:

```yql error=unused_parens
Music.Track.where((.TrackId == 1)).select(.Name)!;
```

`yqlc fix` removes them. Parentheses before `as` are kept, because they show what the name is for:
`(.Composer ?? "") as composer`.

An update that sets a column to itself:

```yql error=self_assignment
Music.Genre.where(.GenreId == 1).update({ Name: .Name })!;
```

And work done twice, which `redundant_query` reports: a condition already in the filter, a statement
that repeats an earlier one with nothing written in between, and columns chosen for `.exists()`,
which reads none:

```yql error=redundant_query
Music.Track.where(.TrackId > 5 && .TrackId > 5).select(.Name)!;
```

```yql error=redundant_query
Music.Album
    .where(a => Music.Track.where((.AlbumId ?? 0) == a.AlbumId).select(.Name).exists())
    .select(.Title)!;
```

---

## 17. The Compiler

### 17.1 Command line

```text
yqlc -c FILE [-o PATH] [-t sqlite] [-O0|-O1|-O2] [--allow-warnings] [--pedantic] [--impact]
        [--explain-opt] [--format human|json]
yqlc fix FILE [--dry-run] [--pedantic] [--strict]
yqlc fmt [--check] [--max-width N] [--indent N] [--lang yql|sql] PATH…
yqlc connect sqlite DB_FILE [-o FILE.yql] [--name NAME] [--force]
yqlc lsp
yqlc explain CODE|LINT
yqlc --help | --version
```

| Flag | Meaning |
|---|---|
| `-c`, `--compile FILE` | the program to compile |
| `-o`, `--output PATH` | a file, or a directory (existing, or ending in `/`) for one `.sql` + `.json` per database |
| `-t`, `--target DIALECT` | override the dialect of every database; only `sqlite` is implemented |
| `-O0`, `-O1`, `-O2` | optimizer level (default `-O1`) |
| `--allow-warnings` | warnings no longer fail the build |
| `--pedantic` | enables the pedantic lints (same as `#pedantic;` in the file) |
| `--strict` | the strict lint levels (same as `#strict;` in the file, §16.5) |
| `--impact` | count affected rows on server databases too; SQLite files are always counted unless the file says `#impact off;` |
| `--explain-opt` | report every optimizer rewrite as an `info[opt]` note |
| `--format human\|json` | diagnostic format (default `human`) |
| `-v`, `--version` | print the version |
| `-h`, `--help` | print the usage |

`-c`, `-o`, `-t`, `--format` and the optimizer level may each be given once. `yqlc explain CODE`
accepts the code in any letter case and prints the long explanation of an error code;
`yqlc explain cross_join` explains a lint, with its default level.

`yqlc fix FILE` applies every **machine-applicable** suggestion (a misspelled column with one
obvious match, a missing `;`, a redundant marker, …) to the file in place, re-checks it, and repeats
until no such fix is left. It lists what it changed, then prints the diagnostics that remain.
Suggestions marked *maybe incorrect* are never applied. With `--dry-run` it prints the changes as
a line diff and leaves the file alone.

Among the lints, `mixed_logic` (parentheses around the `&&` group) and `order_by_in_subquery`
(removing an ordering that SQL does not keep) are applied, because they cannot change a result.
`useless_outer_join` (`.join` instead), `unused_join` (remove the join) and `float_money`
(`Decimal`) only offer their rewrite, as a quick fix in the editor: they change types or may
change rows, so you decide.

`yqlc fmt` formats files in place (see §17.7).

`yqlc connect sqlite app.db -o app.yql` starts a program for an existing database. It writes the
`#App = sqlite("…")` directive, with the path made relative to the new file, one example query,
and at the bottom a comment that lists every table with its YQL column types:

```text
table Album {
    AlbumId:  i64 @pk @auto,
    Title:    String<160>,
    ArtistId: i64 @ref(Artist.ArtistId),
    @index(ArtistId),
}
```

The comment is only a reference for you: the compiler always reads the live schema. The handle
name comes from the file name unless you pass `--name`; without `-o` the file is printed, and an
existing file is only replaced with `--force`. The database is opened read-only.

`yqlc lsp` runs the language server that editors talk to over standard input and output. It
shows the compiler's diagnostics as you type, offers suggestions as quick fixes, and completes
table names (after `Music.`), the columns of the statement's tables (after `.`), methods,
functions, keywords and your own aliases and fns, and formats the document (§17.7).

When a file is opened or saved, the editor shows after each statement of the script how many rows
it affects or returns, as a hint at the end of the line (`3 of 3503 rows (0.1%)`,
`returns 10 rows`). The counts are taken like the impact report (§14.8): read-only, on SQLite,
not for statements whose tables the script changed before them, and never for exported fns,
whose parameters are known only when they run. They stay in place while you edit and are taken
again on the next save. Hovering a statement (its `!`, a method of it, or any part without a
meaning of its own) shows the rows it returns, with their types (`returns at most one row` for
`.first()` and the like); hovering a `let` or a view shows its definition and its typed columns.
Hovering shows a column's type, a table's
columns, an fn's signature and doc comment, or the explanation of an error code or lint. Row counts are skipped in the editor unless the file says
`#impact on;`. Plugins for VS Code and Neovim are in `editors/`.

Human diagnostics are colored when standard error is a terminal; set `NO_COLOR` to turn colors
off. The summary line at the end counts errors and warnings.

### 17.2 Exit codes

| Code | Meaning |
|---|---|
| `0` | success (warnings were allowed, if any) |
| `1` | the program has errors, or warnings without `--allow-warnings` (for `fix`: errors remain after fixing) |
| `2` | a usage problem, an unreadable input file, a refused output path, or a failure to write output |

### 17.3 Output files

No output is written unless compilation succeeds: with any error, or any warning without
`--allow-warnings`, nothing is written at all.

- Without `-o`, the SQL of every database is printed to standard output.
- With `-o file.sql`, the SQL goes to that file and the manifest to `file.json`. This needs a
  program with exactly one database. A path ending in `.json` is refused, because that name is
  reserved for the manifest.
- With `-o out/`, each database gets `out/<Name>.sql` and `out/<Name>.json`. Directories are
  created as needed. Two database names that differ only in letter case are refused, because they
  would collide on case-insensitive file systems.

yqlc refuses to overwrite the input file or any database file it read. Text from the file name is
sanitized before it goes into SQL comments.

Each SQL file starts with a header, and each statement with a comment:

```sql
-- Generated by yqlc 0.1.0 from app.yql. Do not edit.
-- database: Music (sqlite)

-- statement 1
SELECT "Genre"."Name" FROM "Genre";

-- name: track_by_id :one
-- params: ?1 id i64
SELECT "Track"."TrackId", … FROM "Track" WHERE "Track"."TrackId" = CASE WHEN typeof(?1) = 'integer' THEN ?1 ELSE json_extract(…) END LIMIT 1;
```

Fired statements are numbered per database. Exported functions get sqlc-style `-- name: f :kind`
headers, where the kind is `:one` (at most one row: `.first()`, an aggregate without `group_by`,
or an insert of one record with `.returning`), `:many` (rows), `:exec` (an insert without
`.returning`) or `:execrows` (an update or delete without `.returning`), and a `-- params:` line
when they have parameters. Statements of a transaction are wrapped in `BEGIN;` … `COMMIT;`.

### 17.4 The manifest

Every `<Db>.sql` written with `-o` is accompanied by `<Db>.json`. It describes each exported
query precisely enough to generate typed bindings for a host language. This is the manifest of
`track_by_id` and `composer` from §13.5, formatted:

```text
{
  "yqlc": "0.1.0",
  "source": "app.yql",
  "database": "Music",
  "dialect": "sqlite",
  "queries": [
    {
      "name": "track_by_id",
      "doc": "One track by id.",
      "kind": "one",
      "sql": "SELECT \"Track\".\"TrackId\", … FROM \"Track\" WHERE \"Track\".\"TrackId\" = CASE WHEN typeof(?1) = 'integer' THEN ?1 ELSE json_extract('{}', 'yqlc: parameter id is not a valid i64') END LIMIT 1;",
      "params": [
        { "name": "id", "placeholder": "?1", "type": "i64", "nullable": false, "max_len": null }
      ],
      "columns": [
        { "name": "TrackId", "type": "i64", "nullable": false, "max_len": null },
        { "name": "Name", "type": "String<200>", "nullable": false, "max_len": 200 },
        { "name": "AlbumId", "type": "i64", "nullable": true, "max_len": null },
        …
      ]
    },
    {
      "name": "composer",
      "doc": "The composer of a track, if there is one.",
      "kind": "one",
      "sql": "SELECT \"Track\".\"Composer\" FROM \"Track\" WHERE \"Track\".\"TrackId\" = CASE WHEN typeof(?1) = 'integer' THEN ?1 ELSE json_extract(…) END LIMIT 1;",
      "params": [
        { "name": "id", "placeholder": "?1", "type": "i64", "nullable": false, "max_len": null }
      ],
      "columns": [
        { "name": "Composer", "type": "String<220>", "nullable": true, "max_len": 220 }
      ]
    }
  ],
  "allows": []
}
```

When the file contains `#allow` attributes, each one is listed with its reason and line:

```text
"allows": [{ "lint": "inexact_decimal", "reason": "report values are rounded to cents for display", "line": 21 }]
```

- `type` is the base type; nullability is a separate field. `max_len` is the `N` of a `String<N>`,
  and `null` otherwise. The SQL rejects a longer parameter value when it runs (§18.5); bindings
  can reject it earlier, before a round trip to the database.
- A parameter used as an interval count (`x + days(n)`) also has `min` and `max`: the counts that
  can keep a date within the years 0000 to 9999. A larger count always makes the statement fail
  (§18.4), so bindings can reject it up front.
- `doc` is the `---` comment (lines joined with `\n`), or `null`.
- `columns` is empty for writes without `.returning`.
- A query whose function is annotated with a record type (`-> TrackAlbum?`, §13.7) also has
  `"type": "TrackAlbum"`, so generated bindings can share one row type between queries.
- `allows` lists every `#allow(lint, "reason")` in the file, with its line.

The manifest is written even when a database has no exported queries.

### 17.5 The optimizer

The optimizer rewrites the typed program between checking and SQL generation. Its guarantees:

- it only makes rewrites that **cannot change the result**, including NULL behaviour and row
  counts;
- every diagnostic is produced **before** it runs, so optimization can never hide a problem;
- exported signatures (parameters, columns, kinds) never change;
- the output is deterministic: the same input always gives byte-identical SQL.

At `-O1`, the default, it simplifies booleans (`x && true` → `x`, `x || false` → `x`, `!!x` → `x`),
removes duplicate filters, folds integer and string constants that remain, and simplifies
`let`s and subqueries:

- a `let` that is read once, as the main table of a query, and only filters and projects rows is
  merged into that query, so `WITH l AS (SELECT … WHERE a) SELECT … FROM l WHERE b` becomes a
  single `SELECT … WHERE a AND b`;
- in a grouped `let` read once, outer filters that only test group keys move into the `let`,
  before grouping, so fewer rows are grouped;
- a correlated `x.in(subquery)` whose column can't be NULL becomes `EXISTS (… AND x = col)`, which
  stops at the first match. An uncorrelated one stays, because SQLite computes its list once.

`-O0` turns these rewrites off. `-O2` adds three passes over joins and projections:

- **Left join elimination.** A `left_join` none of whose columns are used, joined on a unique key
  of its table, matches at most one row, so it neither adds nor removes rows and is dropped.
  An inner join is never dropped: on SQLite, foreign keys are only enforced on connections that
  turn them on, so a matching row is not guaranteed.
- **`.distinct()` removal**, when the selected columns include a NOT NULL unique key of every
  table, so the rows already differ.
- **Projection pruning.** Output columns of a `let` that nothing in the statement reads are
  dropped (not for `let`s with `.distinct()`, set operations or `let rec`, which depend on every
  column).

```text
$ yqlc -c report.yql -O2 --explain-opt
info[opt]: removed `left_join` of `Album`: none of its columns are used, and it matches at most one row
```

`-O2` does not reorder joins: SQLite's query planner chooses the order of inner joins itself, from
its indexes and statistics, and a `left_join` cannot be reordered without changing the result.
SQLite's planner also skips some of the work these passes remove, so their main gain is SQL that
says only what it needs. Constant folding of integers and
decimals done by the type checker (§8.3) happens at every level, because it is needed to detect
overflow and division by zero. The test suite runs real queries at every level and checks that
the results are identical.

### 17.6 What the output looks like

Generated SQL is meant to be correct before it is pretty:

- every column is qualified with its table, and every identifier is quoted (`"Track"."Name"`), so
  keywords and odd names are always safe;
- every string is quoted with its quotes doubled, and byte strings become hex literals;
- operations are parenthesized whenever SQLite's precedence differs from YQL's (for example `||`
  binds tighter than `*` in SQLite), and often when it doesn't;
- expressions that would have to repeat a complex operand, such as `//` with a complex divisor,
  bind it once in a small subquery instead, so the SQL never grows exponentially;
- values the database does not vouch for (parameters, and columns whose type is not enforced)
  are wrapped in `CASE WHEN … ELSE json_extract('{}', 'yqlc: …') END` checks (§18.5).

Parameters are always bound placeholders. Nothing from a parameter is ever pasted into SQL text,
and identifiers are always static, so a YQL program cannot produce an injectable query.

---

### 17.7 Formatting

`yqlc fmt` lays out `.yql` and `.sql` files the same way every time, so nobody has to:

```text
yqlc fmt app.yql            # format one file in place
yqlc fmt .                  # every .yql and .sql file under the directory
yqlc fmt --check .          # change nothing; show what is not formatted, as a diff (exit 1), for CI
yqlc -c app.yql | yqlc fmt --lang sql -     # format SQL on its way through
```

YQL is laid out like Rust code. A chain stays on one line when it fits; otherwise every call goes
on a line of its own:

```yql
Music.Track
    .join(Music.Album)
    .where(.Track.Milliseconds > 300000 && .Track.UnitPrice > 0.99d)
    .order_by(.Track.Name)
    .select(.Track.Name, .Album.Title as album)!;
```

Lists that do not fit get one item per line and a trailing comma; a table's columns are always one
per line, with their types lined up (and so are the values of a record that takes several lines); the statements of a block (a trigger's `.run`, a `tx`) are one per line; and a block, a
record or a list at the end of a chain stays on the line that starts it (`.run(new => {`,
`.insert({`). Comments stay where they are, and one empty line between statements is kept.

SQL gets a clause per line when a statement does not fit (`SELECT`, `FROM`, `WHERE`, `GROUP BY`,
…), an item per line in long lists, conditions broken before `AND` / `OR`, and indented subqueries
and `CASE … END`. Keywords are written in upper case. Triggers stay on one line, as yqlc writes them.

The formatter changes only layout (and the case of SQL keywords): after formatting, the text is
read again and must have exactly the same tokens and comments, or nothing is written. It formats
code that does not compile, as long as its strings, comments and brackets are complete.

Settings come from a `yqlfmt.toml` in the file's directory or the nearest one above it:

```text
max_width = 100              # the line width
indent_width = 4             # spaces per level
sql_keyword_case = "upper"   # or "lower", or "preserve"
```

`--max-width` and `--indent` override the file. In the editor, "Format Document" runs the same
formatter (with the editor's tab size, unless a `yqlfmt.toml` says otherwise). Changing the case of
SQL keywords also changes the name SQLite gives a result column that is an expression without a
name (`SELECT null` names it `NULL`); yqlc's own SQL names every such column with `AS`.

## 18. Notes on SQLite

SQLite is a small, dynamically typed database, and YQL works around several of its quirks.

### 18.1 What yqlc does for you

| Quirk | What YQL does |
|---|---|
| `LIKE` ignores case for ASCII | `.like` compiles to a case-sensitive `GLOB`, and `.contains` & co. to `instr`/`substr` |
| Whole numbers in `NUMERIC` columns are stored as integers, so `/` truncates | Decimal division is done in floating point (`CAST(a AS REAL) / b`) |
| `trim(x)` only strips spaces | `.trim()` strips spaces, tabs, line feeds, vertical tabs, form feeds and carriage returns |
| A negative `LIMIT` means no limit | parameter limits and offsets are emitted as `max(?N, 0)` |
| Declared column types are not enforced, and bound parameters can have any type | values are checked when the statement runs (§18.5) |
| Integer overflow at run time silently becomes floating point | constant overflow is a compile error |
| Bad text silently converts to `0` | text-to-number conversions are refused |
| Dates and times are stored as text | literals are normalized to SQLite's text format (§5.4) |
| `INSERT … SELECT … ON CONFLICT` is ambiguous to SQLite's parser | yqlc adds `WHERE 1` when the select has no filter |

### 18.2 What it can't fix, and the lints that say so

Some differences can't be hidden in plain SQL. For each, yqlc raises a lint (a warning, so an error
by default), and you decide:

- **`inexact_decimal`.** SQLite has no exact decimal type, so `Decimal` arithmetic on columns, and
  `sum`/`avg` of `Decimal` columns, run in floating point (`0.1 + 0.2 = 0.30000000000000004`).
  Constant arithmetic is exact (§8.3). Remedies: store whole cents in an `i64` column, compare
  with a tolerance using `.between`, or `#allow` it with a reason when small rounding errors are
  fine. Decimal constants with more than about 15 significant digits also lose precision in SQLite.
- **`ascii_case_mapping`.** `lower` and `upper` only change ASCII letters, so `"É".lower()` stays
  `É`. Raised for every `.lower()` / `.upper()`, except on ASCII-only literals.

Types that SQLite does not enforce are not on this list: yqlc checks them at run time instead
(§18.5).

### 18.3 Known limitations

- Integer arithmetic on columns that overflows at run time silently becomes floating point.
- Comparing date and time columns compares text, so it is only correct when the stored values
  use the canonical format of the literals. That is guaranteed for columns that are checked
  (§18.5), and an assumption for those read under `#allow(unenforced_types, …)`.
- `Uuid` values are compared as text, exactly as written: `uuid"0F8F…"` and `uuid"0f8f…"` are
  different values.
- The generated SQL uses window functions (SQLite 3.25 or newer), `NULLS LAST` (3.30),
  `RETURNING` (3.35), the built-in JSON functions of the runtime checks (3.38, §18.5) and
  `RIGHT`/`FULL JOIN` (3.39).

### 18.4 Dates, times and rounding

SQLite has no date types: dates are text, and its date functions compute on that text. YQL's date
functions (§8.10) compile to them, and a few of their rules show through:

- **`now()` and `today()` are UTC.** `datetime('now')` is the current time in UTC, whatever the time
  zone of the machine. Convert in the application if you need local time.
- **Months overflow.** Adding months or years keeps the day number and lets it overflow:
  `date"2024-01-31" + months(1)` is `2024-03-02`, and `date"2024-02-29" + years(1)` is
  `2025-03-01`. Other databases clamp to the last day of the month instead.
- **`DateTime` arithmetic drops fractions of a second.** `datetime(x, '+1 days')` returns whole
  seconds, so `datetime"2024-01-01T00:00:00.5" + days(1)` is `2024-01-02 00:00:00`. `.second()`
  drops the fraction as well.
- **Years 0000 to 9999.** Outside them SQLite's date functions return NULL. YQL checks every
  shifted date instead, so a result outside the range makes the statement fail with
  `yqlc: a date shifted outside the years 0000-9999`, and date arithmetic is never nullable:
  `.InvoiceDate + days(.CustomerId)` is a `DateTime`. A constant shift that leaves the range, like
  `+ years(10000)`, is already E0313 at compile time, and a parameter count gets `min`/`max` in the
  manifest (§17.4) so the application can reject hopeless counts up front.
- **Stored text must be canonical.** The date functions return NULL for text in another format. A
  date column without a CHECK on its format is therefore checked when it is read (§18.5), unless
  the file allows `unenforced_types`.
- **Parts of a date are `i32`.** `.year()` and the other parts return `i32`, so a comparison needs
  an `i32` literal: `.InvoiceDate.year() == 2022i32`.
- **Text SQLite cannot read becomes NULL.** That is why `Date("…")` and the other conversions from
  `String` are nullable. A date *column* never gets that far: its text is checked when it is read
  (§18.5), or it is known to be canonical.
- **`round` rounds halves away from zero**, so `round(2.5)` is `3.0` and `round(-2.5)` is `-3.0`.
  It works in floating point, also on `Decimal`, so `round(2.675d, 2)` is `2.67`; on a `Decimal` it
  raises `inexact_decimal` (§18.2).
- **Parsing text is lenient.** `Date("2024-02-30")` is `2024-03-01`, and `Date("12")` reads the
  number as a Julian day. Only text SQLite cannot read at all becomes NULL.
- **Literals keep milliseconds.** `datetime"2024-01-01T10:00:00.5"` is stored as
  `2024-01-01 10:00:00.500`, the way SQLite writes fractions; more precision than that is E0006.

### 18.5 Runtime checks

SQLite is dynamically typed. A column declared `INTEGER` will store `'abc'`, an `NVARCHAR(200)`
column a thousand characters, and a `DATETIME` column `2021/01/31`, and the driver of your
application will bind whatever you hand it to a placeholder. yqlc can't prevent that at compile
time, but it can keep one promise: **every value a statement produces is exactly what its YQL type
says, or the statement fails.** A `.year()` that is typed `i32` is never NULL because a date was
stored in the wrong format, and a `String<200>` is never 300 characters long.

Where the database does not guarantee a type, the generated SQL checks the value when the
statement runs. Every check has the same shape:

```sql
CASE WHEN <the value is valid> THEN <the value> ELSE json_extract('{}', 'yqlc: <message>') END
```

SQLite has no way to raise an error from a query (`RAISE` works only in triggers), but
`json_extract` with an invalid path is an error that carries the path's text, and `CASE` evaluates
it only when the value is invalid. Your application sees the error with the message in it:

```text
bad JSON path: 'yqlc: parameter n is not a valid String<5>'
```

Look for `yqlc:` in the error text to tell these failures apart from others. This needs SQLite
3.38 or newer, where the JSON functions are built in.

**What is checked.**

- **Parameters** of exported functions, always, at every use: the application binds them, and the
  type in the manifest is only a promise. An `i64` must be an integer, an `i32` an integer in its
  range, a `String<N>` text of at most N characters, a `Date` text in the canonical format, and so
  on (an integer bound to an `f64` parameter is accepted and converted). NULL is accepted only for
  a `T?` parameter. A checked parameter is still a constant for the statement, so filters on it
  use indexes as before.
- **Columns**, where they are read, but only when the database does not already enforce their
  type. A column is enforced when its table is STRICT (for `INTEGER`, `REAL` and `BLOB`; a `TEXT`
  column also needs the CHECK that refuses NUL), or when it has the CHECK constraints that
  `create table` writes (§15.1). Chinook has neither, so all of its columns would be checked,
  except the `INTEGER PRIMARY KEY` ones, which are always integers. Columns of views are checked
  too, while columns of a `let` are not: their values were checked where the `let` read them.
- **Date arithmetic.** A shifted date outside the years 0000 to 9999 fails the statement with
  `yqlc: a date shifted outside the years 0000-9999` instead of becoming NULL (§18.4).
- **Arithmetic.** SQLite does not fail on a bad result: an integer overflow quietly becomes a
  real, and an `f64` computation with no numeric answer (`inf - inf`) becomes NULL. YQL checks
  instead (below).

Without the book's usual `#allow` (see the preface), a query on Chinook shows the column checks:

```yql
-- this file does not say #allow(unenforced_types, …)
Music.Invoice.where(.Total > 20.0d).select(.InvoiceId, .InvoiceDate)!;
```

```sql
SELECT "Invoice"."InvoiceId",
       CASE WHEN typeof("Invoice"."InvoiceDate") = 'text'
                 AND "Invoice"."InvoiceDate" GLOB '[0-9][0-9][0-9][0-9]-*'
                 AND ("Invoice"."InvoiceDate" IS datetime("Invoice"."InvoiceDate")
                      OR ("Invoice"."InvoiceDate" IS strftime('%Y-%m-%d %H:%M:%f', "Invoice"."InvoiceDate")
                          AND "Invoice"."InvoiceDate" NOT GLOB '*.000'))
            THEN "Invoice"."InvoiceDate"
            ELSE json_extract('{}', 'yqlc: Invoice.InvoiceDate holds a value that is not DateTime') END
         COLLATE BINARY AS "InvoiceDate"
  FROM "Invoice"
  WHERE CASE WHEN typeof("Invoice"."Total") IN ('integer', 'real') THEN "Invoice"."Total"
             ELSE json_extract('{}', 'yqlc: Invoice.Total holds a value that is not Decimal') END COLLATE BINARY > 20.0;
```

If one of the matching invoices had `2021/01/31` as its date, the statement would fail with
`bad JSON path: 'yqlc: Invoice.InvoiceDate holds a value that is not DateTime'`. Rows that SQLite
returned before it reached that invoice may already have reached your application; a write that
fails this way changes nothing.

**What it costs.** The checks on values that are only returned are cheap. A checked column in a
filter would be more expensive, because SQLite cannot use an index for `CASE … END = 5`. So in a
filter, yqlc also tests the bare column first: `.where(.CustomerId == 5)` on Chinook's `Invoice`
becomes `"Invoice"."CustomerId" = 5 AND (CASE … END COLLATE BINARY = 5)` and searches the index on
`CustomerId`. The same goes for `<`, `<=`, `>`, `>=`, `.in([...])`, `.between(…)`, `.is_null()`,
a literal `.like(…)` or `.starts_with(…)`, and for the NULL idiom `(.AlbumId ?? 0) == 1`, which
becomes `"Track"."AlbumId" = 1 AND (COALESCE(…, 0) = 1)` (with a parameter instead of `1`:
`("Track"."AlbumId" = ?1 OR "Track"."AlbumId" IS NULL) AND …`). Every row the index finds is still
checked; a row the bare test drops is one the check would have rejected anyway. This only happens
in filters (`where`, join conditions, grouped `where`), never in an output or under `!`, where it
could hide a bad value. The `non_sargable` lint reports filters that still cannot use an index.

The bare test decides on the stored value, so a row whose value is invalid can be dropped before
its check runs. Usually that changes nothing: a row with `CustomerId = 'x'` is not customer 5. But
under a negation it can change an answer instead of failing: in
`!M.R.where(.k == 3).exists()`, a row with `k = 'x'` counts as "no match". If bad data must
**always** fail the statement, write `#guards loud;` at the top of the file. yqlc then reads every
checked value through its check, and prints a note that filters on those columns can no longer
use an index and may be much slower. `#guards silent;` is the default.

**Turning the column checks off.** When you know that the data has its declared types, because
only your own application writes it, or because you have checked it, say so with
`#allow(unenforced_types, "<why>")`. Like any `#allow`, it applies to the next item, or to the
whole file when written with `;`, and the reason goes into the manifest (§17.4):

```yql
#allow(unenforced_types, "Chinook is a read-only sample whose values all have their declared types");

Music.Invoice.where(.Total > 20.0d).select(.InvoiceId, .InvoiceDate)!;
```

```sql
SELECT "Invoice"."InvoiceId", "Invoice"."InvoiceDate" FROM "Invoice" WHERE "Invoice"."Total" > 20.0;
```

The checks of parameters and of arithmetic stay: they protect against the application, the
calendar and the limits of numbers, not against the stored data. `unenforced_types` is a pedantic lint
(§16.3): with `#pedantic;` each checked column read is reported, which is a quick way to find the
places a file depends on unenforced data, and `#deny(unenforced_types);` makes every one an error.

**Arithmetic checks.** These do not depend on the data being trusted, and are always written:

- **Integer overflow.** Each chain of `+`, `-`, `*` and negation on integers that involves a column
  or a parameter is checked once, at its top: an overflow anywhere in the chain turns the result
  into a real, so `typeof(…) = 'integer'` catches it. A short chain is repeated inside the check
  (`CASE WHEN typeof(a + 1) = 'integer' THEN a + 1 ELSE … END`); a longer one is computed once in a
  subquery, `(SELECT CASE … v … END FROM (SELECT <chain> AS v))`. `/` and `//` check their result
  too (`i64::MIN / -1` overflows). The message is `yqlc: integer overflow`.
- **`i32` range.** An `i32` result must also lie within the `i32` range, with the same message.
  (Integer `sum` needs no check: SQLite already fails on its overflow.)
- **NaN.** Non-null `f64` arithmetic and `sum` of `f64` are wrapped in
  `coalesce(…, json_extract('{}', 'yqlc: arithmetic gave no number (NaN)'))`, so they never become
  NULL.
- **`i64(x)`** of an `f64` or `Decimal` checks that `x` is within the `i64` range, instead of
  letting SQLite clamp it: `yqlc: a number outside the range of i64`.

```yql
--- A track's length plus a pause, and its length scaled.
fn padded(id: i64, pause: i64, scale: f64) = Music.Track.where(.TrackId == id)
  .select(.Milliseconds + pause as ms, f64(.Milliseconds) * scale as scaled, i64(f64(.Milliseconds) * scale) as rounded)!;
```

```sql
-- name: padded :many
-- params: ?1 id i64, ?2 pause i64, ?3 scale f64
SELECT (SELECT CASE WHEN (typeof(v) = 'integer') THEN v ELSE json_extract('{}', 'yqlc: integer overflow') END
          FROM (SELECT "Track"."Milliseconds" + CASE WHEN typeof(?2) = 'integer' THEN ?2 ELSE json_extract(…) END AS v)) AS "ms",
       coalesce(CAST("Track"."Milliseconds" AS REAL) * CASE WHEN typeof(?3) IN ('real', 'integer') THEN CAST(?3 AS REAL) ELSE json_extract(…) END,
                json_extract('{}', 'yqlc: arithmetic gave no number (NaN)')) AS "scaled",
       (SELECT CASE WHEN (v >= -9223372036854775808.0 AND v < 9223372036854775808.0) THEN CAST(v AS INTEGER)
                    ELSE json_extract('{}', 'yqlc: a number outside the range of i64') END
          FROM (SELECT coalesce(CAST("Track"."Milliseconds" AS REAL) * CASE … END, json_extract(…)) AS v)) AS "rounded"
  FROM "Track" WHERE "Track"."TrackId" = CASE WHEN typeof(?1) = 'integer' THEN ?1 ELSE json_extract(…) END;
```

**Other things in the SQL that are deliberate.** A few details of the generated SQL look odd but
are needed to keep YQL's meaning:

- **`COLLATE` after a checked column.** A `CASE` has no collation, so a checked column states the
  column's own one (`… END COLLATE NOCASE`, or `COLLATE BINARY`) wherever SQLite would have used
  it: in comparisons, sort, group and partition keys, `min` / `max`, and output columns. Checked
  and unchecked reads therefore compare and sort alike.
- **`"c" = v AND CASE … END = v`.** The bare comparison next to a checked one lets SQLite use an
  index (see *What it costs* above).
- **`CAST(2 AS INTEGER)` as a sort or group key.** SQLite reads a bare integer in `ORDER BY` or
  `GROUP BY` as a column position, so when a constant ends up there (for example after the
  optimizer merges a `let` with a constant column), it is written as a cast.

**Not needing checks at all.** The better fix is a schema that enforces its types. Tables made
with `create table` (§15.1) and columns added with `.add_column` carry the CHECK constraints yqlc
recognizes, so they are read without checks. For a table made elsewhere, use a STRICT table, or
add the same CHECKs. yqlc recognizes them only in exactly the form `create table` writes, so
`CHECK (typeof(x) = 'integer' OR x > 0)` does not count.

**The limit.** CHECK constraints hold only for writes that go through SQLite with its default
settings. A program that turns them off with `PRAGMA ignore_check_constraints = ON`, or that edits
the database file directly, can still store values the table claims to refuse, and yqlc then
reads them unchecked. That is why only enforced columns are read without checks, and why reading
any other column unchecked needs an explicit `#allow` with a reason.

---

## 19. Cookbook

This chapter collects complete programs for common tasks. Each one compiles as shown.

### 19.1 A page of results

Paging needs a stable order, a page size and an offset. Both come from the application, so they
are parameters; YQL clamps them at zero.

```yql
--- One page of an album's tracks, in track order.
fn album_page(album: i64, size: i64, skip: i64) = Music.Track
  .where((.AlbumId ?? 0) == album)
  .order_by(.TrackId)
  .offset(skip)
  .limit(size)
  .select(.TrackId, .Name, .Milliseconds // 1000 as seconds)!;
```

```sql
-- name: album_page :many
-- params: ?1 album i64, ?2 size i64, ?3 skip i64
SELECT "Track"."TrackId", "Track"."Name",
  CASE WHEN (typeof((…)) = 'integer') THEN ("Track"."Milliseconds" / 1000 - (…)) ELSE json_extract(…) END AS "seconds" FROM "Track"
  WHERE COALESCE("Track"."AlbumId", 0) = CASE WHEN typeof(?1) = 'integer' THEN ?1 ELSE json_extract(…) END
  ORDER BY "Track"."TrackId"
  LIMIT max(CASE WHEN typeof(?2) = 'integer' THEN ?2 ELSE json_extract(…) END, 0)
  OFFSET max(CASE WHEN typeof(?3) = 'integer' THEN ?3 ELSE json_extract(…) END, 0);
```

### 19.2 A search box

User input is matched as plain text, never as a pattern. The parameter is an unbounded `String`.
A `String<N>` would also work, and would make the statement fail on longer search text (§13.2);
choose it when the application should limit what users type, not because the query needs it.

```yql
--- Tracks whose name or composer contains the search text.
fn search(text: String, max_rows: i64) = Music.Track
  .where(.Name.contains(text) || (.Composer ?? "").contains(text))
  .order_by(.Name)
  .limit(max_rows)
  .select(.TrackId, .Name, .Composer)!;
```

### 19.3 Optional filters

A nullable parameter means "no filter" when it is NULL:

```yql
--- Tracks, optionally of one media type, no longer than a maximum length.
fn short_tracks(media: i64?, max_ms: i64) = Music.Track
  .where(.Milliseconds <= max_ms)
  .where(media.is_null() || .MediaTypeId == media)
  .select(.Name, .Milliseconds)!;
```

### 19.4 Reusable building blocks

Templates over `Query<T>` compose like functions, and each use is checked in place:

```yql
fn on_album(q: Query<Track>, album: i64) = q.where((.AlbumId ?? 0) == album);
fn longest_first(q: Query<Track>) = q.order_by(.Milliseconds.desc());

--- The three longest tracks of an album.
fn top_three(album: i64) = longest_first(on_album(Music.Track, album)).limit(3).select(.Name)!;

longest_first(Music.Track.all_rows()).limit(10).select(.Name)!;
```

### 19.5 A sales report

Grouping across joins, with a group filter and an explicit decision about decimal rounding:

```yql
--- Revenue per genre, best first, for genres with more than 100 sales.
#allow(inexact_decimal, "report values are rounded to cents for display")
fn revenue_by_genre() = Music.InvoiceLine
  .all_rows()
  .join(Music.Track)
  .left_join(Music.Genre)
  .group_by(.Genre.Name)
  .select(.Genre.Name as genre, count() as sales, sum(.InvoiceLine.UnitPrice * Decimal(.InvoiceLine.Quantity)) as revenue)
  .where(.sales > 100)
  .order_by(sum(.InvoiceLine.UnitPrice * Decimal(.InvoiceLine.Quantity)).desc())!;
```

Note the `Decimal(...)` conversion: `UnitPrice` is a `Decimal` and `Quantity` an `i64`, and YQL
does not multiply them without being told.

### 19.6 Customers and their support representative

A `left_join` keeps customers without a representative; the nullable columns are given defaults:

```yql
--- Every customer with the name of their support representative, if any.
fn customers_with_rep() = Music.Customer
  .all_rows()
  .left_join(Music.Employee)
  .order_by(.Customer.LastName, .Customer.FirstName)
  .select(
    .Customer.FirstName,
    .Customer.LastName,
    (.Employee.LastName ?? "(none)") as rep
  )!;
```

### 19.7 Save or update

An upsert keyed by the primary key, exported for the application:

```yql
--- Creates a genre, or renames it if the id exists.
fn save_genre(id: i64, name: String) = Music.Genre
  .insert({ GenreId: id, Name: name.truncate(120) })
  .on_conflict(.GenreId)
  .update({ Name: name.truncate(120) })!;
```

### 19.8 A careful cleanup script

A maintenance script that moves tracks out of a genre and removes it, in one transaction, with a
threshold that stops the build if the update would touch more rows than expected:

```yql
#deny rows > 500;

Music.tx {
  Music.Track.where((.GenreId ?? 0) == 25).update({ GenreId: 1 })!;
  Music.Genre.where(.GenreId == 25).delete().returning(.GenreId, .Name)!;
}
```

If the data changes and the update would affect more than 500 rows, compilation fails with
`error[impact]` and no SQL is written.

### 19.9 Monthly sales

Revenue per month of a year chosen by the application, with the revenue of the year so far. The
months are grouped in a `let`, and a running `sum` over that named query adds them up:

```yql
#allow(inexact_decimal, "report values are rounded to cents for display")
let monthly = Music.Invoice.all_rows()
  .group_by(.InvoiceDate.year(), .InvoiceDate.month())
  .select(.InvoiceDate.year() as year, .InvoiceDate.month() as month, count() as invoices, sum(.Total) as revenue);

--- Invoices and revenue per month of one year, with the revenue of the year so far.
#allow(inexact_decimal, "report values are rounded to cents for display")
fn monthly_sales(year: i32) = monthly
  .where(.year == year)
  .order_by(.month)
  .select(.month, .invoices, round(.revenue, 2) as revenue, round(sum(.revenue).over(order_by: .month), 2) as year_to_date)!;
```

```sql
-- name: monthly_sales :many
-- params: ?1 year i32
WITH "monthly" AS (SELECT CAST(strftime('%Y', "Invoice"."InvoiceDate") AS INTEGER) AS "year",
    CAST(strftime('%m', "Invoice"."InvoiceDate") AS INTEGER) AS "month", COUNT(*) AS "invoices", SUM("Invoice"."Total") AS "revenue"
  FROM "Invoice" WHERE CAST(strftime('%Y', "Invoice"."InvoiceDate") AS INTEGER)
    = CASE WHEN typeof(?1) = 'integer' AND ?1 BETWEEN -2147483648 AND 2147483647 THEN ?1 ELSE json_extract(…) END
  GROUP BY CAST(strftime('%Y', "Invoice"."InvoiceDate") AS INTEGER), CAST(strftime('%m', "Invoice"."InvoiceDate") AS INTEGER))
SELECT "monthly"."month", "monthly"."invoices", round("monthly"."revenue", 2) AS "revenue",
       round(SUM("monthly"."revenue") OVER (ORDER BY "monthly"."month"), 2) AS "year_to_date"
  FROM "monthly" ORDER BY "monthly"."month";
```

The filter on `.year`, a group key of the `let`, is written on the outer query but appears inside
the `WITH`: the optimizer moves it before the grouping, so only that year's invoices are grouped
(§17.5). The parameter is an `i32`, the type of `.year()`, so the application passes the year as is (and its check
refuses one outside the 32-bit range). On
Chinook, `monthly_sales(2022)` starts with `1 | 7 | 52.62 | 52.62` and `2 | 7 | 46.62 | 99.24`.

### 19.10 Top three tracks of each album

The top-N-per-group pattern of §11.6, across a join and exported for the application:

```yql
let ranked = Music.Track.all_rows().join(Music.Album)
  .select(.Album.Title as album, .Track.Name as track, .Track.Milliseconds,
    row_number().over(partition_by: .Album.AlbumId, order_by: [.Track.Milliseconds.desc(), .Track.TrackId]) as pos);

--- The three longest tracks of every album.
fn top_tracks_per_album() = ranked
  .where(.pos <= 3)
  .order_by(.album, .pos)
  .select(.album, .pos, .track, .Milliseconds // 1000 as seconds)!;
```

### 19.11 Time between orders

`lag` reads a customer's previous invoice, and `.diff_days` measures the gap. Giving `lag` the
current date as its default makes the first gap 0 and keeps the result non-null:

```yql
--- A customer's invoices with the days since their previous one.
fn invoice_gaps(customer: i64) = Music.Invoice
  .where(.CustomerId == customer)
  .order_by(.InvoiceDate)
  .select(
    .InvoiceId,
    .InvoiceDate,
    .InvoiceDate.diff_days(lag(.InvoiceDate, 1, .InvoiceDate).over(order_by: .InvoiceDate)) as days_since_previous
  )!;
```


### 19.12 Pages that stay fast

`.offset(n)` makes the database read and skip `n` rows, so late pages get slower (the
`large_offset` lint warns past 1000). Keyset pagination remembers the last row shown instead:

```yql
--- The next page of tracks after the last one shown.
fn tracks_after(last_id: i64, page: i64) = Music.Track
    .where(.TrackId > last_id)
    .order_by(.TrackId)
    .limit(page)
    .select(.TrackId, .Name)!;
```

The filter on the key uses its index, so every page costs the same.

### 19.13 A status column

An enum names the states a row can be in; `match` moves between them and covers every state
without a `_` arm:

```yql
type Status = enum("draft", "sent", "paid");

Music.create table Bill {
    id:     i64 @pk @auto,
    status: Status = "draft",
    total:  Decimal @check(.total >= 0d),
}!;

--- Moves a bill to its next status.
fn advance(id: i64) = Music.Bill
    .where(.id == id)
    .update({ status: match .status { "draft" => "sent", "sent" => "paid", "paid" => "paid" } })!;

--- The bills in one status, given as text by the application ("draft" for anything else).
fn bills_in(state: String) = Music.Bill
    .where(.status == (Status(state) ?? "draft"))
    .order_by(.id)
    .select(.id, .total)!;
```

A misspelled state anywhere in the file is a compile error (E0359), and the database refuses one
written by any other program.

### 19.14 An audit log

A trigger records every price change, whoever makes it:

```yql
Music.create table PriceChange {
    id:        i64 @pk @auto,
    track:     i64,
    old_price: Decimal,
    new_price: Decimal,
    changed:   DateTime = now(),
}!;

let trigger log_prices = Music.Track
    .after_update(.UnitPrice)
    .when((old, new) => new.UnitPrice != old.UnitPrice)
    .run((old, new) => {
        Music.PriceChange.insert({
            track:     new.TrackId,
            old_price: old.UnitPrice,
            new_price: new.UnitPrice,
        })!;
    })!;
```

`.after_update(.UnitPrice)` runs the trigger only for updates that set the price, and `.when`
skips the ones that set it to what it was.

### 19.15 Everyone below a manager

A recursive `let` inside a function walks a tree from one row down:

```yql
--- Everyone who reports to a manager, directly or not, and how far below.
fn reports(manager: i64) {
    let rec below = Music.Employee
        .where((.ReportsTo ?? 0) == manager)
        .select(.EmployeeId, .LastName, 1 as depth)
        .union_all(
            Music.Employee
                .all_rows()
                .join(below, (e, b) => e.ReportsTo == b.EmployeeId)
                .select((e, b) => (e.EmployeeId, e.LastName, b.depth + 1 as depth)),
        );
    below.all_rows().order_by(.depth, .EmployeeId).all_cols()!
}
```

### 19.16 Arithmetic without overflow checks

SQLite turns an integer overflow into a real number, so yqlc checks the result of integer
arithmetic when the statement runs (§18.5). When CHECK constraints bound the operands, the result
cannot overflow, and the check is left out:

```yql
Music.create table Stock {
    id:    i64 @pk @auto,
    units: i64 @check(.units.between(0, 1000000)),
    cents: i64 @check(.cents.between(0, 100000)),
}!;

Music.Stock.all_rows().order_by(.id).select(.id, .units * .cents as value)!;
```

```sql
SELECT "Stock"."id", "Stock"."units" * "Stock"."cents" AS "value" FROM "Stock" ORDER BY "Stock"."id";
```

The bounds are the database's, so they also hold for rows other programs write.

---

## 20. Tooling

The compiler is one binary, `yqlc`, and everything around the language is a subcommand of it: the
formatter, the fixer, the language server and the explanations. This chapter puts them together.

### 20.1 Setting up an editor

Build the compiler and put it on your `PATH`:

```text
cargo build --release
cp target/release/yqlc ~/.local/bin/
```

**VS Code**: build the extension in `editors/vscode` (`npm install`, `npm run compile`,
`npx vsce package`) and install the `.vsix` with *Extensions: Install from VSIX…*. If `yqlc` is not on
`PATH`, set `yql.serverPath`. The extension also highlights ```` ```yql ```` code blocks in
Markdown files and in the Markdown preview, so notes and documentation about your queries are
colored too.

**Neovim**: add `editors/nvim` to the runtime path and call `require("yql").setup()`; with
lazy.nvim, `{ dir = "~/src/yqlc/editors/nvim", name = "yql", ft = "yql", opts = {} }`. Turn on
inlay hints with `vim.lsp.inlay_hint.enable()` and format with `vim.lsp.buf.format()`. `setup()`
also makes Vim's Markdown syntax highlight ```` ```yql ```` code blocks.

Any other editor works the same way: run `yqlc lsp` for files of type `yql`.

### 20.2 What the editor shows

- **Errors and lints as you type**, the same as `yqlc` prints, with their codes; hover one for its
  explanation.
- **Quick fixes** for the suggestions `yqlc fix` would apply, and for the ones only you should decide.
- **Completion** of tables after `Music.`, of the statement's columns after `.`, of methods,
  functions and your own names, following the schema changes earlier in the file.
- **Hovers**: a column's type, a table's columns, an fn's signature and doc comment, a `let`'s
  columns, and for any statement the rows it returns, with their types.
- **Row counts** after each statement of the script: `3 of 3503 rows (0.1%)` for a write,
  `returns 10 rows` for a query, counted read-only when the file is opened or saved.
- **Format Document**, the same as `yqlc fmt`.

### 20.3 Keeping a project formatted

`yqlc fmt .` formats every `.yql` and `.sql` file under a directory. A `yqlfmt.toml` at the top of the
project fixes the style for everyone:

```text
max_width = 100
indent_width = 4
sql_keyword_case = "upper"
```

`yqlc fmt --check .` changes nothing, prints a diff of what it would change, and exits with 1 when
something is not formatted, which is what a CI job wants (§17.7).

### 20.4 Fixing what can be fixed

`yqlc fix app.yql` applies every fix that cannot change what the program does: a misspelled column
with one match, a missing `;`, a redundant marker, parentheses that group nothing, columns chosen
for `.exists()`, … It checks the file again after each round and lists what it changed;
`--dry-run` shows the changes as a diff instead. The fixes that may change rows or types are only
offered in the editor.

### 20.5 A strict build

`#strict;` (§16.5) at the top of every file, or `--strict` in the build, turns the warnings that
point at wrong results and slow queries into errors that `--allow-warnings` cannot relax. A CI job
for a YQL project:

```text
name: yql
on: [push, pull_request]
jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: cargo install --git https://github.com/phdgamer0/yqlc yqlc
      - run: yqlc fmt --check .
      - run: yqlc -c app.yql --strict -o out/
```

The manifest it writes (`out/Music.json`) records `"strict": true` and every `#allow` with its
reason, so a review can see each exception and why it was made.

### 20.6 Asking the compiler

`yqlc explain E0304` prints the long explanation of an error, and `yqlc explain implicit_order`
explains a lint, with its default and strict levels. The same texts appear when you hover a
diagnostic in the editor.

---

## Appendix A. Grammar

The implemented grammar, in EBNF. Terminals are quoted. `{ x }` means zero or more, `[ x ]`
optional.

```text
program     = { item } ;
item        = { attribute } ( directive | use | alias | let | typedef | function | statement | transaction ) ;
use         = "use" STRING ";" ;
let         = "let" [ "rec" ] IDENT "=" expr ";"
            | "let" [ "rec" ] ( "view" | "temp" ) IDENT "=" expr "!" ";"
            | "let" "trigger" IDENT "=" path "." TIMING "(" [ "." NAME { "," "." NAME } ] ")"
                [ "." "when" "(" rows "=>" expr ")" ] "." "run" "(" rows "=>" "{" { expr "!" ";" } "}" ")" "!" ";" ;
rows        = IDENT | "(" IDENT "," IDENT ")" ;                         (* TIMING: before_insert … instead_of_delete *)
typedef     = "type" IDENT "=" "{" [ NAME ":" type { "," NAME ":" type } [ "," ] ] "}" ";"
            | "type" IDENT "=" "enum" "(" STRING { "," STRING } [ "," ] ")" ";" ;
attribute   = "#" ( "allow" | "warn" | "deny" ) "(" NAME [ "," STRING ] ")" ;      (* no ";": next item *)
directive   = "#" IDENT "=" IDENT "(" STRING ")" ";"                               (* database *)
            | attribute ";"                                                        (* file-wide lint *)
            | "#" ( "warn" | "deny" ) ( "rows" | "ratio" ) ">" NUMBER ";"           (* threshold *)
            | "#" "impact" ( "on" | "off" ) ";"
            | "#" "pedantic" ";" ;
alias       = "alias" IDENT "=" expr ";" ;
function    = "fn" IDENT "(" [ param { "," param } [ "," ] ] ")" [ "->" type ] body ;
param       = IDENT ":" type ;
type        = path [ "<" type_arg { "," type_arg } ">" ] [ "?" ] ;
type_arg    = INTEGER | type ;
path        = IDENT { "." NAME } ;
body        = "=" expr [ "!" ] ";"
            | "{" { ( "alias" | "let" ) IDENT "=" expr ";" } expr [ "!" ] [ ";" ] "}" ;
statement   = expr [ "!" ] ";" ;                                       (* without "!": E0105 *)
transaction = IDENT "." "tx" "{" { expr "!" ";" } "}" [ ";" ] ;

expr        = unary { binop unary } ;                                  (* see Appendix B *)
unary       = { "-" | "!" | "not" } postfix ;
postfix     = primary { "." NAME [ args ]
                      | "." "add_column" "(" column ")"
                      | "." "create" "table" IDENT "{" [ entry { "," entry } [ "," ] ] "}" } ;
entry       = column | attr ;                                          (* create table *)
column      = NAME ":" type { attr } [ "=" expr ] ;
attr        = "@" NAME [ "(" [ expr { "," expr } ] ")" ] ;
primary     = literal | "." NAME | IDENT [ args ] | "(" expr ")" | raw
            | "[" [ expr { "," expr } [ "," ] ] "]" | lambda | record | if | match ;
raw         = "raw" "<" type ">" args ;                                (* first argument: a STRING *)
if          = "if" expr "{" expr "}" { "else" "if" expr "{" expr "}" } "else" "{" expr "}" ;
match       = "match" expr "{" [ ( expr | "_" ) "=>" expr { "," ( expr | "_" ) "=>" expr } [ "," ] ] "}" ;
record      = "{" [ NAME ":" expr { "," NAME ":" expr } [ "," ] ] "}" ;
args        = "(" [ arg { "," arg } [ "," ] ] ")" ;
arg         = [ NAME ":" ] expr [ "as" NAME ] ;                          (* "name:" in calls of fns and .over(...), else E0308 *)
lambda      = ( IDENT | "(" [ IDENT { "," IDENT } ] ")" ) "=>" ( expr | "(" arg { "," arg } ")" ) ;
literal     = INTEGER | FLOAT | DECIMAL | STRING | "true" | "false" | "null"
            | ( "date" | "time" | "datetime" | "uuid" | "b" ) STRING ;
```

`NAME` is an identifier or a keyword. After `.`, and after `as`, keywords are allowed, so a column
may be called `type` or `match`. Numbers take the suffixes `i32`, `i64`, `f64` and `d`. A literal
prefix (`date`, `b`, …) must be directly followed by the quote. The two characters of an operator
such as `==` may be separated by spaces on the same line.

---

## Appendix B. Operator Precedence

From tightest to loosest:

| Level | Operators | Associativity |
|---|---|---|
| 1 | `.method()`, `.Col`, `f(…)` | left |
| 2 | unary `-`, `!`, `not` | right |
| 3 | `*` `/` `//` `%` | left |
| 4 | `+` `-` `++` | left |
| 5 | `==` `!=` `<` `<=` `>` `>=` | none (cannot chain, E0104) |
| 6 | `&&` `and` | left |
| 7 | `\|\|` `or` | left |
| 8 | `??` | right |

`??` binds loosest, so `a ?? b == c` means `a ?? (b == c)`: parenthesize defaults. `as` is not an
operator; it names a column in `.select(…)` and `.returning(…)`. The firing `!` is not an operator
either; it can only end a statement.

---

## Appendix C. Error Codes

Run `yqlc explain CODE` for a longer explanation with examples. Lints and `impact` use their
names instead of codes (Appendix D, §14.8).

**E00xx: characters and literals**

| Code | Meaning |
|---|---|
| E0001 | invalid character (`&`, `\|`, `$`, a backtick, …) |
| E0002 | unterminated string literal |
| E0003 | invalid number suffix, exponent or digit separator |
| E0004 | unknown escape sequence in a string |
| E0005 | unterminated block comment |
| E0006 | invalid literal contents: date, time, datetime, uuid, or like pattern |

**E01xx: syntax**

| Code | Meaning |
|---|---|
| E0101 | syntax error (expected something else), including misplaced items in `tx { }` |
| E0102 | `!` in the wrong place: on an alias, inside an expression, or twice |
| E0104 | chained comparison (`a < b < c`) |
| E0105 | a statement that does nothing: a query that is never fired, a bare value, an empty transaction |
| E0106 | `as` outside `.select(...)` / `.returning(...)` |
| E0110 | a dialect of the language design that is not implemented yet (Appendix E) |

**E02xx: names**

| Code | Meaning |
|---|---|
| E0201 | unknown table, or a table that is not part of this query |
| E0202 | unknown column |
| E0203 | unknown name, or a name used before it is defined, or a recursive call |
| E0204 | tables from different databases in one query, insert or transaction |
| E0205 | a name, parameter, lambda parameter or record field defined twice |
| E0206 | unknown method or field (including `.unwrap()`) |
| E0207 | unknown dialect |
| E0208 | unknown or malformed type, a record used as a value type, an empty record |
| E0209 | a `use` of a file that cannot be read, or an import cycle |
| E0210 | something other than a definition in a file imported with `use` |

**E03xx: types and rules**

| Code | Meaning |
|---|---|
| E0301 | mismatched types |
| E0302 | a nullable value where a non-null one is required, or `null` where none is expected |
| E0303 | a string that may be too long for its column |
| E0304 | missing `.all_rows()` |
| E0305 | missing `.all_cols()` |
| E0306 | redundant safety marker |
| E0307 | a column that is neither grouped nor aggregated |
| E0308 | wrong number of arguments |
| E0309 | `.all_rows()` not directly on the table |
| E0310 | query methods in the wrong order |
| E0311 | a query method applied twice |
| E0312 | a value of the wrong kind: firing a non-query, a query where a value is expected, a lambda or record in the wrong place |
| E0313 | literal or constant out of range or invalid (overflow, NUL in a string, negative row count) |
| E0314 | a column used outside a query method |
| E0315 | an unnamed computed column, or duplicate output column names |
| E0316 | an operation not defined for this type, or an unsupported conversion |
| E0317 | division by a constant zero |
| E0318 | empty list in `.in([])` or `.insert([])` |
| E0319 | conversion to the type the value already has |
| E0320 | a filter, ordering key, grouping key, join condition or aggregate argument that does not depend on the row |
| E0321 | a condition that is always true |
| E0322 | aliases or functions nested too deeply |
| E0323 | ambiguous column in a query over several tables |
| E0324 | an output column name that is also a table column, used in a group filter |
| E0325 | aggregate not allowed here, or nested |
| E0326 | calling an exported function |
| E0327 | return type does not match the body |
| E0328 | query parameter on an exported function |
| E0329 | wrong number of lambda parameters |
| E0330 | a statement that expands to too large an expression |
| E0331 | `.distinct()` with an unselected ordering key |
| E0332 | a write combined with methods it can't have |
| E0333 | missing required column in an insert, or an insert of no columns |
| E0334 | records of one insert set different columns |
| E0335 | conflict target is not a unique key |
| E0336 | writing to a view that has no `instead of` trigger for that write (or to a `let`) |
| E0337 | writing to a generated column |
| E0338 | malformed threshold, or `#impact` set twice |
| E0339 | an unreachable `match` arm |
| E0340 | a `match` that does not cover every value |
| E0341 | a `let` with the name of a table of its database |
| E0342 | a malformed `let rec` |
| E0343 | a set operation whose right side is itself combined |
| E0344 | an `.in(...)` subquery or a query used as a value that does not return exactly one column |
| E0345 | an aggregate in a subquery over only the enclosing query's columns |
| E0346 | a name that is already taken: an existing table, a column defined twice, a second index on the same columns |
| E0347 | an invalid column or table definition (attributes, keys, defaults, references, what SQLite cannot add) |
| E0348 | a column or table that cannot be dropped (or truncated) because something depends on it |
| E0349 | a schema change in an exported fn, or used as a value |
| E0350 | a `let` or view used after a schema change to a table it reads (§15.6) |
| E0351 | a window function outside `.select(...)` / `.order_by(...)`, or nested in another one |
| E0352 | a window function without `.over(...)`, or `.over(...)` on something that is not a window function or aggregate |
| E0353 | an invalid window: an unknown or repeated argument of `.over(...)`, or a missing `order_by:` |
| E0354 | an interval (`days(n)`, …) outside `date ± interval`, or one a `Date` or `Time` cannot take |
| E0355 | a query used as a value that may return several rows (§9.7) |
| E0356 | a `let` in a function, a `Query<X>` argument or a joined query that depends on an enclosing row |
| E0357 | `raw<T>` SQL that is not a string literal, or not one deterministic expression (§8.12) |
| E0358 | an invalid trigger: timing and target do not fit, `old`/`new` that does not exist, or a body statement that is not a plain write |
| E0359 | a text that is not a value of an enum, or a string that may not be one (§6.6) |
| E0360 | constant values that a CHECK constraint of the table rejects (§15.10) |
| E0361 | two rows of one insert with the same key (§15.10) |

**E05xx: databases**

| Code | Meaning |
|---|---|
| E0501 | the schema of a database cannot be read |
| E0502 | a column type with no YQL equivalent |
| E0503 | a join condition that cannot be inferred from foreign keys |
| E0504 | SQLite rejects a schema change when it is tried on an empty copy of the schema (§15.5) |

**E07xx: lint attributes**

| Code | Meaning |
|---|---|
| E0701 | `#allow` without a reason |
| E0702 | unknown lint name |
| E0703 | item attribute with no item after it |

**E09xx: internal**

| Code | Meaning |
|---|---|
| E0999 | internal compiler error: a statement produced neither SQL nor an error. Please report it |

The language design also reserves E04xx (injection rules; `raw` reports E0357 and E0308 instead)
and E06xx (dialect support); no implemented feature reports them yet.

---

## Appendix D. Lints

Every lint can be set with `#allow(lint, "reason")`, `#warn(lint)` and
`#deny(lint)` (§16.4).

| Lint | Default | Fires on | Example |
|---|---|---|---|
| `float_equality` | warn | `==`, `!=` or `.in([...])` on `f64` | `f64(.Milliseconds) == 1.5` |
| `useless_default` | warn | `x ?? d` where `x` is never NULL | `.Name ?? ""` |
| `self_assignment` | warn | an update that sets a column to itself | `.update({ Name: .Name })` |
| `redundant_query` | warn | a condition already in the filter, or a statement repeated with nothing written in between | `.where(.a > 1 && .a > 1)` |
| `unused_parens` | warn | parentheses that group nothing (`yqlc fix` removes them) | `.where((.TrackId == 1))` |
| `useless_null_check` | warn | `.is_null()` / `.is_some()` on a value that is never NULL | `.Name.is_null()` |
| `contradiction` | warn | a condition, or a part of one, that is never true: it folds to `false`, or its integer conditions leave no value | `.TrackId > 5 && .TrackId < 3` |
| `tautology` | warn | a part of a condition that is always true (a whole `.where` that is always true is E0321) | `.TrackId > 5 && 1 == 1` |
| `non_sargable` | warn | a filter comparing a computation on one indexed column | `.TrackId + 1 == 5` |
| `leading_wildcard` | warn | `.contains`, `.ends_with` or a `.like("%…")` on an indexed column | `.Name.contains("x")` with an index on `Name` |
| `unindexed_filter` | warn | a filter on a large table that no index helps | §16.3 |
| `unindexed_join` | warn | a join on a large table with no index on either key | §16.3 |
| `select_without_limit` | warn | a whole large table without `.limit` | §16.3 |
| `large_offset` | warn | `.offset(n)` with a literal above 1000 | `.offset(5000)` |
| `distinct_after_join` | warn | `.distinct()` on a joined query | |
| `order_by_in_subquery` | warn | `.order_by` without a limit in a `let` or subquery, where the order is not kept | `let l = q.order_by(.Name);` |
| `float_money` | warn | an `f64` column, cast or output named like money (`price`, `total`, …) | `price: f64` |
| `useless_outer_join` | warn | an outer join on a NOT NULL foreign key, or one whose optional side a filter requires | §16.3 |
| `unused_join` | warn | a joined table that nothing reads (not in grouped or aggregate queries) | `.join(Music.Album).select(.Track.Name)` |
| `unused_let_column` | warn | a `let` column that no statement reads | §16.3 |
| `count_nullable` | warn | `count(x)` on a nullable `x` | `count(.Composer)` |
| `inexact_decimal` | warn | `Decimal` arithmetic on columns, `sum`/`avg` of `Decimal`, on SQLite | `.UnitPrice * 2d` |
| `ascii_case_mapping` | warn | `.lower()` / `.upper()` on SQLite, except on ASCII literals | `.Name.lower()` |
| `update_pk` | warn | an update that sets a primary key column | `.update({ TrackId: 6 })` |
| `delete_without_returning_in_tx` | warn | a delete inside `tx { }` without `.returning(...)` | §14.7 |
| `drop_in_script` | warn | `.drop()`, `.truncate()` or `.drop_column(...)` outside `tx { }` | §15.4 |
| `plaintext_secret` | **deny** | a literal or parameter written to a column named like a password or token | §14.9 |
| `cross_join` | **deny** | any `.cross_join` | §10.4 |
| `raw_sql` | warn | any `raw<T>(...)` | §8.12 |
| `like_param` | warn | a parameter of an exported function in a `.like(...)` pattern | §8.6 |
| `unused_alias` | warn | an alias (top-level or local) that is never used | `alias x = 1;` |
| `unused_fn` | warn | a template that is never called | |
| `unused_let` | warn | a `let` that is never used | |
| `unused_param` | warn | a parameter that is never used | `fn f(x: i64) = 1;` |
| `unused_type` | warn | a record type that is never used | `type T = { a: i64 };` |
| `unused_db` | warn | a database that is never used | |
| `shadowed_binding` | warn | a parameter, local alias or lambda parameter that hides a top-level name | `fn f(Music: i64)` |
| `shadowed_builtin` | **deny** | an fn named like a built-in function | `fn days(n: i64) = …` (§13.6) |
| `missing_doc` | pedantic | an exported fn without a `---` doc comment | |
| `magic_number` | pedantic | a number other than 0 or 1 in a `.where` (name it with an `alias`) | `.Milliseconds > 300000` |
| `long_chain` | pedantic | more than 8 method calls in one chain | |
| `mixed_logic` | pedantic | `&&` and `\|\|` mixed without parentheses | `a && b \|\| c` |
| `implicit_order` | pedantic | `.limit` / `.first()` without `.order_by`, on a query with several rows | `.select(.Name).first()` |
| `unenforced_types` | pedantic | a read of a column whose type the database does not enforce, which is checked at run time; allowing it reads such columns unchecked | `.InvoiceDate` on Chinook (§18.5) |
| `impact` | — | not a lint, but `#allow(impact, "reason")` exempts an item from thresholds | §14.8 |

The "unused" lints are skipped when the file has syntax errors, or when an expansion limit stopped
the compiler from looking at every use, and never apply to definitions imported with `use`.

---

## Appendix E. What Is Not Implemented Yet

The SQLite dialect is complete: everything in this book works. What the language design
(`docs/SPEC.md`) adds beyond it is designed but not built, and gives error **E0110** (or a usage
error on the command line) rather than a confusing message:

- the `mysql` and `tsql` dialects (and `-t` for them);
- on PostgreSQL: writes, schema changes, triggers and `raw<T>(...)`;
- the dialect-aware passes of `-O2`.

**PostgreSQL** (16 or newer) compiles everything that reads. The schema comes from a snapshot file
that you write once and commit, so a compile needs no server:

```text
yqlc schema pull postgres://me@localhost/shop -o shop.schema.json
```

```text
#Shop = postgres("shop.schema.json");

fn order_by_id(id: i32) = Shop.orders.where(.order_id == id).all_cols().first()!;
```

The output uses `$1` placeholders. A query gives the same rows as on SQLite; `docs/SPEC.md` §33
lists the few places where the two differ (text order follows the database's collation, `Decimal`
is exact, `now()` is the transaction's time). Three things to know when you start:

- PostgreSQL's `integer` and `smallint` columns are `i32`, so literals compared with them are
  written `5i32`. `bigint` is `i64`.
- `timestamptz` columns are `DateTimeTz`, a moment in time. `DateTime(t)` gives its date and time
  in UTC, and `DateTimeTz(d)` goes back.
- Columns of an enum type are enums (§6.6), compared and sorted as text.

A non-literal length in `.truncate(n)` is not a missing feature: the length is part of the
result's type, so it must be an integer literal (E0313).

---

## Appendix F. Function and Method Reference

Every function and method that a YQL program can call, grouped by what it works on. This is a
quick reference: each entry has the signature, what it does in a sentence or two, a short example
and, where it helps, the SQL it becomes on SQLite. The "More" column gives the section that
explains the idea in full. The examples under each table are compiled by the test suite, so they are
known to work. (`x` stands for any value, `n` for a number, `s` for a text, `q` for a query.)

**Functions and methods.** A **method** is called on a value with a dot: `.Name.lower()` or
`Music.Track.limit(3)`. A **function** is called with the value inside the parentheses:
`abs(x)`, `count()`. Window functions are both: `rank().over(…)`. Calls on *queries* start from a
table and are described in F.1 to F.5. Calls on *values* (a column, a literal, a parameter) are in
F.6 to F.12. All of them follow the rules of chapter 6 and 7: arguments must have the right type,
and most of them refuse an argument that may be NULL (`T?`) until you have dealt with the NULL.

- [F.1 Reading rows: query methods](#f1-reading-rows-query-methods)
- [F.2 Joining and combining queries](#f2-joining-and-combining-queries)
- [F.3 Writing rows](#f3-writing-rows)
- [F.4 Changing the schema](#f4-changing-the-schema)
- [F.5 Triggers, views and transactions](#f5-triggers-views-and-transactions)
- [F.6 NULL handling and comparisons](#f6-null-handling-and-comparisons)
- [F.7 Text](#f7-text)
- [F.8 Numbers](#f8-numbers)
- [F.9 Dates and times](#f9-dates-and-times)
- [F.10 Conversions](#f10-conversions)
- [F.11 Aggregates](#f11-aggregates)
- [F.12 Window functions](#f12-window-functions)
- [F.13 Keywords that build values and queries](#f13-keywords-that-build-values-and-queries)

### F.1 Reading rows: query methods

Query methods are chained after a table, in the order a query is written (§9.1). The row of a
query is available inside them as `.Column`.

| Signature | What it does | More |
|---|---|---|
| `.all_rows()` | Safety marker: "this reads or changes every row". Required when there is no `where`; an error when there is one. | §4.1 |
| `.all_cols()` | Safety marker: "return every column" (SQL `SELECT *`). Required when there is no `.select`. | §4.2 |
| `.where(cond)` | Keeps the rows for which `cond` is true. After `.group_by` it filters whole groups (SQL `HAVING`). | §9.2, §11.3 |
| `.select(expr [as name], …)` | Chooses the output columns. Give a computed column a name with `as`. | §9.3 |
| `.order_by(key, …)` | Sorts the rows. `.Col.desc()` sorts downwards, `.Col.asc()` upwards (the default). NULLs come last. | §9.4 |
| `.limit(n)` | Returns at most `n` rows. It does not count as a filter. | §9.5 |
| `.offset(n)` | Skips the first `n` rows. Used with `.limit` to make pages. | §9.5 |
| `.first()` | At most one row (`LIMIT 1`). In an exported function the result type ends in `?`. | §9.5, §13.5 |
| `.distinct()` | Removes duplicate rows from the result. | §9.6 |
| `.group_by(key, …)` | One output row per different value of the keys. The `.select` may then use only the keys and aggregates. | §11.1 |
| `.exists()` | `true` if the query has at least one row. Used inside a condition. | §9.7 |
| `.desc()`, `.asc()` | Direction of a sort key, only inside `.order_by(…)` and `order_by:` of a window. | §9.4 |

```yql
Music.Genre.where(.GenreId < 4).all_cols()!;
Music.Genre.all_rows().all_cols().limit(3)!;
Music.Track.where(.TrackId < 5).select(.Name, .Milliseconds // 1000 as seconds)!;
Music.Track.all_rows().order_by(.Milliseconds.desc(), .Name.asc()).limit(3).offset(3).select(.Name)!;
Music.Track.where(.TrackId == 1).select(.Name).first()!;
Music.Genre.all_rows().select(.Name).distinct()!;
Music.Album.all_rows().group_by(.ArtistId).select(.ArtistId, count() as albums).where(.albums >= 10)!;
Music.Artist.where(a => Music.Album.where(b => b.ArtistId == a.ArtistId).exists()).select(.Name).limit(2)!;
```

`.where(.albums >= 10)` after a `.select` is the group filter (`HAVING COUNT(*) >= 10`). Every
statement above is a query, and the `!` at its end runs it.

### F.2 Joining and combining queries

| Signature | What it does | More |
|---|---|---|
| `.join(Db.Table [, (a, b) => cond])` | Inner join: pairs rows of two tables that satisfy the condition. Without a condition the foreign key is used. Rows without a partner disappear. | §10.1 |
| `.left_join(Db.Table [, cond])` | Keeps every row of the left side; the right side's columns become nullable. | §10.4 |
| `.right_join(Db.Table [, cond])` | Keeps every row of the joined table; the left side's columns become nullable. Must come before any `.where`. | §10.4 |
| `.full_join(Db.Table [, cond])` | Keeps every row of both sides; every column becomes nullable. | §10.4 |
| `.cross_join(Db.Table)` | Every pair of rows. Denied by default (lint `cross_join`). | §10.4 |
| `q1.union(q2)` | The rows of both queries, without duplicates. | §9.8 |
| `q1.union_all(q2)` | The rows of both queries, keeping duplicates. | §9.8 |
| `q1.intersect(q2)` | The rows that are in both queries. | §9.8 |
| `q1.except(q2)` | The rows of `q1` that are not in `q2`. | §9.8 |
| `x.in(q)` | `true` if the value is one of the rows of the one-column query `q`. | §9.7 |

```yql
Music.Album.where(.AlbumId < 4).join(Music.Artist).select(.Album.Title, .Artist.Name as artist)!;
Music.Artist.where(.ArtistId < 4).left_join(Music.Album).select(.Artist.Name, .Album.Title)!;
Music.Album.right_join(Music.Artist).where(.Artist.ArtistId < 4).select(.Album.Title, .Artist.Name)!;
Music.Album.where(.AlbumId < 4).join(Music.Artist, (al, ar) => al.ArtistId == ar.ArtistId).select(.Album.Title, .Artist.Name)!;
Music.Genre.where(.GenreId < 3).select(.GenreId).union(Music.Genre.where(.GenreId > 23).select(.GenreId))!;
Music.Genre.where(.GenreId < 3).select(.GenreId).union_all(Music.Genre.where(.GenreId < 2).select(.GenreId))!;
Music.Genre.where(.GenreId < 5).select(.GenreId).intersect(Music.Genre.where(.GenreId > 2).select(.GenreId))!;
Music.Genre.where(.GenreId < 5).select(.GenreId).except(Music.Genre.where(.GenreId > 2).select(.GenreId))!;
Music.Genre.where(.GenreId.in(Music.Track.where(.TrackId < 4).select(.GenreId ?? 0 as g))).select(.Name)!;
```

The two queries of `union`, `union_all`, `intersect` and `except` must produce the same columns.
`union` of `GenreId` 1, 2 with 24, 25 gives `1 2 24 25`; `union_all` of `1 2` with `1` gives `1 2 1`.

### F.3 Writing rows

A write is fired with `!` like a read. A write with no `where` needs `.all_rows()` (§4.1).
A fired write returns the number of changed rows (`:execrows`), or the rows that `.returning` names.

| Signature | What it does | More |
|---|---|---|
| `.insert({ Col: value, … })` | Inserts one row. Columns that are NULL-able or have a default may be left out. | §14.1 |
| `.insert([{ … }, { … }])` | Inserts several rows. | §14.1 |
| `.insert(q)` | Inserts the rows of a query (its columns must fit the table). | §14.1 |
| `.update({ Col: value, … })` | Changes the matching rows. A value may use the row's own columns (`.Milliseconds + 1000`). | §14.2 |
| `.update(r => { Col: value, … })` | The same, naming the row so that a value can read other tables (a correlated subquery). | §14.2 |
| `.delete()` | Deletes the matching rows. | §14.4 |
| `.returning(expr, …)` | After an insert, update or delete: return these values of the written rows. | §14.5 |
| `.on_conflict(.Col, …)` | After `.insert`: what to do when the row clashes with an existing key. Follow it with `.ignore()` or `.update({…})`. | §14.6 |
| `.ignore()` | After `.on_conflict`: skip the row that clashes. | §14.6 |

```yql
Music.Genre.insert({ Name: "Synthwave" })!;
Music.Genre.insert([{ Name: "Vaporwave" }, { Name: "Chillwave" }])!;
Music.Genre.insert({ Name: "Lofi" }).returning(.GenreId)!;
Music.Track.where(.TrackId == 5).update({ Milliseconds: .Milliseconds + 1000 })!;
Music.Genre.where(.GenreId > 100).delete().returning(.GenreId)!;
Music.Genre.insert({ GenreId: 1, Name: "Rock" }).on_conflict(.GenreId).ignore()!;
Music.Genre.insert({ GenreId: 1, Name: "Rock" }).on_conflict(.GenreId).update({ Name: "Rock" })!;
```

`.on_conflict(.GenreId).update(…)` is an *upsert*: insert, or update the row that is in the way.
The SQL of the first statement is `INSERT INTO "Genre" ("Name") VALUES ('Synthwave');`.

### F.4 Changing the schema

These methods change tables, not rows. They take effect in order: later statements of the file
see the new shape (chapter 15). Dropping and truncating need `.all_rows()` before them.

| Signature | What it does | More |
|---|---|---|
| `Db.create table T { col: Type @attr = default, …, @index(…) }` | Creates a table. Column attributes: `@pk`, `@auto`, `@unique`, `@ref(…)`, `@check(…)`, … | §15.1, §15.2 |
| `.add_column(name: T @attr = default)` | Adds a column. A NOT NULL column needs a default. | §15.3 |
| `.rename_column(.Old, "New")` | Renames a column; indexes, foreign keys and views follow. | §15.3 |
| `.rename("New")` | Renames the table; foreign keys and views follow. | §15.3 |
| `.drop_column(.Col)` | Removes a column and its data. Not allowed for keys, indexed columns and foreign keys. | §15.3 |
| `.add_index(.A, .B, …, name: "idx")` | Adds an index (a lookup structure that makes filters on those columns fast). Named `Table_A_B_idx` unless `name:` is given. | §15.3 |
| `.all_rows().drop()` | Drops the table with all its rows. | §15.4 |
| `.all_rows().truncate()` | Deletes every row but keeps the table. | §15.4 |

```yql
Music.create table Review {
    id: i64 @pk @auto,
    track: i64 @ref(Music.Track.TrackId),
    stars: i64,
    title: String<80>,
    body: String?,
}!;
Music.Review.add_column(verified: bool = false)!;
Music.Review.rename_column(.title, "headline")!;
Music.Review.add_index(.stars)!;
Music.Review.rename("Opinion")!;

Music.tx {
    Music.Opinion.drop_column(.body)!;
    Music.Opinion.all_rows().truncate()!;
    Music.Opinion.all_rows().drop()!;
}
```

The last three destroy data, so the compiler wants them inside a transaction (lint `drop_in_script`,
§15.4): if a later statement fails, they are undone.

### F.5 Triggers, views and transactions

A **trigger** is a set of statements the database runs by itself when rows of a table change. A
**view** is a saved query that reads like a table. A **transaction** makes several statements
succeed or fail together.

| Signature | What it does | More |
|---|---|---|
| `let trigger name = Db.T.after_insert().run(new => { …! })!;` | Creates a trigger. The timing is `before_`, `after_` or `instead_of_` plus `insert`, `update` or `delete`. | §15.8 |
| `.after_update(.Col, …)` | An update trigger that runs only for updates that set one of these columns. | §15.8 |
| `.when(row => cond)` | Optional: run the trigger only for rows where the condition is true. | §15.8 |
| `.run(row => { stmt!; … })` | The statements of the trigger. The lambda names the row: `new`, `old`, or `(old, new)` for updates. | §15.8 |
| `fail("message")!;` | In a trigger body: makes the write that fired the trigger fail with the message. | §15.8 |
| `skip()!;` | In a `before_` or `instead_of_` trigger: do not write the row, and end the trigger. | §15.8 |
| `name.drop()!;` | Drops a trigger by its name. | §15.8 |
| `let view name = q!;` | Creates a view in the database. `let temp name = q!;` creates one for the connection only. | §12.3 |
| `Db.tx { stmt!; … }` | Runs the statements in one transaction: all of them take effect, or none do. | §14.7 |

```yql
Music.create table TrackLog { id: i64 @pk @auto, what: String<20>, track: i64 }!;

let trigger log_new_track = Music.Track.after_insert().run(new => {
    Music.TrackLog.insert({ what: "added", track: new.TrackId })!;
})!;

let trigger keep_invoices = Music.Invoice.before_delete()
    .when(old => old.Total > 0d)
    .run(old => { fail("paid invoices are kept")!; })!;

let trigger tidy_genres = Music.Genre.before_insert().run(new => {
    if new.Name.is_null() {
        skip()!;
    }
})!;

let trigger log_price = Music.Track.after_update(.UnitPrice).run((old, new) => {
    Music.TrackLog.insert({ what: "price changed", track: new.TrackId })!;
})!;

keep_invoices.drop()!;

let view long_tracks = Music.Track.where(.Milliseconds > 600000).select(.TrackId, .Name)!;

Music.tx {
    Music.Genre.insert({ GenreId: 40, Name: "New" })!;
    Music.Track.where(.TrackId == 1).update({ GenreId: 40 })!;
}
```

### F.6 NULL handling and comparisons

A value of type `T?` may be NULL and cannot be used where a `T` is needed (chapter 7). These
are the tools for it, and for comparing and testing values.

| Signature | What it does | SQL | More |
|---|---|---|---|
| `x ?? d` | `x`, or the default `d` when `x` is NULL. Needs parentheses in most expressions. | `COALESCE(x, d)` | §7.3 |
| `x.is_null()` | `true` if `x` is NULL. | `x IS NULL` | §7.3 |
| `x.is_some()` | `true` if `x` is not NULL. After it, `x` counts as not NULL. | `x IS NOT NULL` | §7.3 |
| `x.is(y)` | Equal to `y`, where NULL equals NULL. Never NULL itself. | `x IS y` | §7.3 |
| `x.is_not(y)` | Not equal to `y`, where NULL equals NULL. Never NULL itself. | `x IS NOT y` | §7.3 |
| `x.map(v => f(v))` | NULL when `x` is NULL, otherwise `f` of its value. | `CASE WHEN x IS NOT NULL THEN … END` | §7.3 |
| `x.in([a, b, …])` | `true` if `x` equals one of the listed values. | `x IN (a, b, …)` | §8.7 |
| `x.between(lo, hi)` | `lo <= x && x <= hi`, both ends included. | `x BETWEEN lo AND hi` | §8.7 |
| `a == b`, `a != b`, `<`, `<=`, `>`, `>=` | Comparisons. Both sides need the same type and may not be NULL. | `=`, `<>`, … | §8.4 |
| `a && b`, `a \|\| b`, `!a` | Logic: and, or, not. (`and`, `or`, `not` mean the same.) | `AND`, `OR`, `NOT` | §8.4 |
| `greatest(a, b, …)` | The largest of several values of one row. | `max(a, b, …)` | §8.11 |
| `least(a, b, …)` | The smallest of several values of one row. | `min(a, b, …)` | §8.11 |

```yql
Music.Track.where(.TrackId >= 62 && .TrackId <= 65).select(.TrackId, .Composer ?? "(none)" as composer)!;
Music.Track.where(.Composer.is_null()).select(.TrackId).limit(3)!;
Music.Track.where(.Composer.is_some()).select(.TrackId, .Composer).limit(3)!;
Music.Customer.where(.Country.is("Norway")).select(.FirstName)!;
Music.Customer.where(.Country.is_not("USA")).select(.FirstName).limit(3)!;
Music.Track.where(.TrackId < 3).select(.Composer.map(c => c.len()) as n)!;
Music.Track.where(.GenreId.is_some() && .GenreId.in([1, 2])).select(.Name).limit(3)!;
Music.Track.where(.TrackId.between(1, 5) && !(.TrackId == 3)).select(.Name)!;
Music.Track.where(.TrackId < 3).select(greatest(.TrackId, 2) as g, least(.TrackId, 2) as l)!;
```

### F.7 Text

All of these need a text that is not NULL. Matching is case-sensitive.

| Signature | Result | What it does | More |
|---|---|---|---|
| `a ++ b` | `String` | Joins two texts. Lengths add up. | §8.5 |
| `s.len()` | `i64` | The number of characters. | §8.5 |
| `s.lower()`, `s.upper()` | `String` | Lowercase, uppercase. On SQLite only ASCII letters change (lint `ascii_case_mapping`). | §8.5, §18.2 |
| `s.trim()` | `String` | Removes spaces, tabs and line breaks at both ends. | §8.5 |
| `s.contains(t)` | `bool` | `true` if `s` contains `t`. `t` is plain text, never a pattern. | §8.5 |
| `s.starts_with(t)` | `bool` | `true` if `s` begins with `t`. | §8.5 |
| `s.ends_with(t)` | `bool` | `true` if `s` ends with `t`. | §8.5 |
| `s.like("pattern")` | `bool` | Matches the whole text against a pattern: `%` is any text, `_` is one character. | §8.6 |
| `s.truncate(n)` | `String<n>` | Cuts the text to at most `n` characters. `n` is a literal. | §8.5, §6.5 |
| `s.substr(start, len)` | `String` | `len` characters from position `start`, counting from 0. | §8.5 |
| `s.repeat(k)` | `String` | The text `k` times. | §8.5 |
| `s.replace(from, to)` | `String` | Every `from` in the text becomes `to`. | §8.5 |
| `s.find(t)` | `i64?` | The position of the first `t`, counting from 0; NULL when it is not there. | §8.5 |

```yql
#allow(ascii_case_mapping, "the track names are mostly ASCII")
Music.Track.where(.Name.len() > 80).select(.Name.lower() as l, .Name.upper() as u, .Name.trim() as t)!;
Music.Track.where(.Name.contains("Rock")).select(.Name).limit(3)!;
Music.Track.where(.Name.starts_with("The ") && .Name.ends_with("?")).select(.Name)!;
Music.Track.where(.Name.like("A%")).select(.Name).limit(3)!;
Music.Track.where(.TrackId < 3).select(.Name ++ "!" as loud, .Name.truncate(10) as short, .Name.substr(0, 4) as first4, "ab".repeat(3) as rep)!;
```

`.contains("Rock")` is `instr("Track"."Name", 'Rock') > 0` in SQL, and `.like("A%")` is
`"Track"."Name" GLOB 'A*'`. User input should go through `.contains`, `.starts_with` or `.ends_with`:
a `%` in their argument is just a percent sign.

### F.8 Numbers

| Signature | Result | What it does | More |
|---|---|---|---|
| `a + b`, `a - b`, `a * b` | same type | Arithmetic. Both sides have the same type. Integer overflow is checked. | §8.2 |
| `a / b` | same type | Division. On integers it truncates toward zero (`-7 / 2` is `-3`). SQL gives NULL for a zero divisor, so the type is `T?` unless the divisor is known not to be zero. | §8.2 |
| `a // b` | integer | Floor division of integers: `-7 // 2` is `-4`. | §8.2 |
| `a % b` | integer | The remainder of integers, with the sign of the dividend: `-7 % 2` is `-1`. | §8.2 |
| `-a` | same type | Negation. | §8.2 |
| `abs(x)` | same type | The value without its sign. | §8.8 |
| `ceil(x)` | same type | Rounds an `f64` or `Decimal` up to a whole number. | §8.11 |
| `floor(x)` | same type | Rounds an `f64` or `Decimal` down to a whole number. | §8.11 |
| `round(x, digits)` | same type | Rounds to `digits` decimals (a literal from 0 to 15; default 0). Halves go away from zero. | §8.11 |
| `greatest(a, b, …)`, `least(a, b, …)` | same type | The largest or smallest of several values (see F.6). | §8.11 |

```yql
Music.Track.where(.TrackId < 3).select(abs(.TrackId - 5) as a, .TrackId * 2 as twice, .TrackId // 2 as half, .TrackId % 2 as odd)!;
Music.Track.where(.TrackId < 3).select(ceil(f64(.TrackId) / 2.0) as c, floor(f64(.TrackId) / 2.0) as f, round(f64(.TrackId) / 3.0, 2) as r)!;
Music.Track.where(.TrackId < 3).select(f64(.Milliseconds) / 60000.0 as minutes)!;
```

`f64(.TrackId) / 2.0` converts the integer first, because YQL never mixes an integer and a float
(§6.3). The sums, averages, minimums and maximums of many rows are aggregates (F.11).

### F.9 Dates and times

Dates are text in SQLite; YQL checks their format (§8.10, §18.4).

| Signature | Result | What it does | More |
|---|---|---|---|
| `now()` | `DateTime` | The current date and time in UTC, the same everywhere in one statement. | §8.10 |
| `today()` | `Date` | The current date in UTC. | §8.10 |
| `d.year()`, `d.month()`, `d.day()` | `i32` | A part of a `Date` or `DateTime`. The month is 1 to 12. | §8.10 |
| `t.hour()`, `t.minute()`, `t.second()` | `i32` | A part of a `Time` or `DateTime`. | §8.10 |
| `d.weekday()` | `i32` | The day of the week of a `Date` or `DateTime`: 0 is Sunday, 6 Saturday. | §8.10 |
| `d.format("%Y-%m")` | `String` | The date or time as text; the format is a checked literal. | §8.10 |
| `dt.date()` | `Date` | The date part of a `DateTime`. | §8.10 |
| `a.diff_days(b)` | `i64` | Whole days from `b` to `a`, rounded toward zero. | §8.10 |
| `a.diff_seconds(b)` | `i64` | Whole seconds from `b` to `a`, for `DateTime` or `Time`. | §8.10 |
| `d + days(n)`, `d - days(n)` | like `d` | Adds or subtracts days. Also `months(n)` and `years(n)`; for a `DateTime` also `hours(n)`, `minutes(n)` and `seconds(n)`. | §8.10 |

An interval (`days(30)`) is not a value on its own: it can only be added to or subtracted from a date,
written after it. A month that is too short overflows: `date"2024-01-31" + months(1)` is
`2024-03-02` (§18.4).

```yql
Music.Invoice.where(.InvoiceId < 3).select(.InvoiceDate.year() as y, .InvoiceDate.month() as mo, .InvoiceDate.day() as d, .InvoiceDate.date() as dt)!;
Music.Invoice.where(.InvoiceId < 3).select(.InvoiceDate.hour() as h, .InvoiceDate.minute() as mi, .InvoiceDate.second() as s)!;
Music.Invoice.where(.InvoiceId < 3).select(.InvoiceDate.date().diff_days(date"2021-01-01") as days, .InvoiceDate.diff_seconds(datetime"2021-01-01 00:00:00") as secs)!;
Music.Invoice.where(.InvoiceId < 3).select(.InvoiceDate + days(30) as due, .InvoiceDate + hours(2) as h, .InvoiceDate - minutes(5) as m)!;
Music.Invoice.where(.InvoiceId < 3).select(.InvoiceDate + seconds(1) as s, .InvoiceDate + months(1) as mo, .InvoiceDate + years(1) as y)!;
Music.Invoice.where(.InvoiceId < 3).select(now() as n, today() as t)!;
```

### F.10 Conversions

YQL never converts between types by itself. You call the **type as a function** (§6.4).
A conversion keeps nullability, and converting a value to the type it already has is an error (E0319).

| Signature | What it does |
|---|---|
| `i32(x)` | To `i32`, from `i64`, `f64`, `Decimal` or `bool`. A value out of range fails the statement. |
| `i64(x)` | To `i64`, from `i32`, `f64`, `Decimal`, `bool`, or text (then the result is `i64?`). Truncates toward zero. |
| `f64(x)` | To `f64`, from `i32`, `i64`, `Decimal`, or text (then `f64?`). |
| `Decimal(x)` | To `Decimal`, from `i32`, `i64`, `f64`, or text (then `Decimal?`). |
| `String(x)` | To text, from any type except `bool` and `Bytes`. |
| `bool(x)` | An integer as a `bool`: 0 is false, anything else is true. |
| `Bytes(s)` | The UTF-8 bytes of a text. |
| `Uuid(s)` | A UUID read from text (lowercased); `Uuid?`, NULL if the text is not one. |
| `Json(s)` | A JSON document read from text; `Json?`, NULL if the text is not valid JSON. |
| `Date(x)` | The date of a `DateTime`, or a `Date?` read from text. |
| `DateTime(x)` | Midnight of a `Date`, or a `DateTime?` read from text. |
| `Time(x)` | The time of a `DateTime`, or a `Time?` read from text. |
| `T(x)` for an `enum` type `T` | Text that is one of the values, or NULL (§6.6). |

```yql
Music.Track.where(.TrackId < 3).select(i32(.TrackId) as i, i64(.UnitPrice) as l, f64(.TrackId) as f, Decimal(.TrackId) as d, String(.TrackId) as s, bool(.TrackId) as b)!;
Music.Track.where(.TrackId < 3).select(Bytes(.Name) as b, Uuid("x") as u, Json("{}") as j)!;
Music.Track.where(.TrackId < 3).select(Date("2021-01-01") as d, DateTime("2021-01-01 00:00:00") as dt, Time("10:00:00") as t)!;
Music.Track.where(.TrackId == 1).select(i64("12") as twelve, i64(String(.TrackId) ++ "0") as ten)!;
```

### F.11 Aggregates

An aggregate summarizes many rows into one value (chapter 11). Alone in a `.select` it
summarizes the whole query into one row; with `.group_by` it gives one value per group.

| Signature | Result | What it does | SQL |
|---|---|---|---|
| `count()` | `i64` | The number of rows. | `COUNT(*)` |
| `count(x)` | `i64` | The number of rows where `x` is not NULL. Lint `count_nullable` if `x` may be NULL. | `COUNT(x)` |
| `count_distinct(x)` | `i64` | The number of different non-NULL values of `x`. | `COUNT(DISTINCT x)` |
| `sum(x)` | the number's type | The total. NULL for no rows. | `SUM(x)` |
| `sum_distinct(x)` | the number's type | The total of the different values. | `SUM(DISTINCT x)` |
| `avg(x)` | `f64` or `Decimal` | The average. | `AVG(x)` |
| `avg_distinct(x)` | `f64` or `Decimal` | The average of the different values. | `AVG(DISTINCT x)` |
| `min(x)`, `max(x)` | the type of `x` | The smallest, the largest. | `MIN(x)`, `MAX(x)` |

```yql
Music.Track.all_rows().select(count() as n, count_distinct(.GenreId) as genres, sum_distinct(.Milliseconds) as sd)!;
Music.Track.all_rows().select(sum(.Milliseconds) as total, avg(.Milliseconds) as mean, min(.Milliseconds) as shortest, max(.Milliseconds) as longest, avg_distinct(.Milliseconds) as ad)!;
#allow(count_nullable, "counting the tracks that have a composer")
Music.Track.all_rows().select(count(.Composer) as with_composer)!;
```

`sum` and `avg` of a `Decimal` are not exact on SQLite and raise the lint `inexact_decimal`
(§18.2). `sum`, `avg`, `min` and `max` of an empty set are NULL, so without `.group_by` their type is
nullable: write `(sum(.x) ?? 0)`.

### F.12 Window functions

A window function computes a value from related rows but keeps every row (§11.4). It is
written as a call followed by `.over(partition_by: keys, order_by: keys)`; both arguments are optional
and take one expression or a list. `preceding: n` / `following: n` (or `unbounded`) limit an aggregate
or `first_value` to rows around the current one. Window functions can only appear in `.select(…)` and `.order_by(…)`.
Every one except the aggregates needs `order_by:`.

| Signature | Result | The value for each row |
|---|---|---|
| `row_number().over(…)` | `i64` | 1, 2, 3, … in window order. |
| `rank().over(…)` | `i64` | The position, with gaps after ties (1, 1, 3). |
| `dense_rank().over(…)` | `i64` | The position, without gaps (1, 1, 2). |
| `percent_rank().over(…)` | `f64` | `(rank - 1) / (rows - 1)`, from 0 to 1. |
| `cume_dist().over(…)` | `f64` | The fraction of rows up to and including this one. |
| `ntile(n).over(…)` | `i64` | The bucket from 1 to `n` (`n` is a positive literal). |
| `lag(x [, k [, default]]).over(…)` | type of `x` | `x` of the row `k` rows before (default 1). NULL when there is none, unless a default is given. |
| `lead(x [, k [, default]]).over(…)` | type of `x` | `x` of the row `k` rows after. |
| `first_value(x).over(…)` | type of `x` | `x` of the first row of the window. |
| `count(…)`, `sum(…)`, `avg(…)`, `min(…)`, `max(…)` with `.over(…)` | as in F.11 | The aggregate over the window; every row is kept. |

```yql
Music.Artist.where(.ArtistId < 4).select(.Name, row_number().over(order_by: .Name) as n, rank().over(order_by: .Name) as r, lag(.Name).over(order_by: .Name) as prev, lead(.Name).over(order_by: .Name) as next, first_value(.Name).over(order_by: .Name) as first)!;
Music.Artist.where(.ArtistId < 4).select(.ArtistId, dense_rank().over(order_by: .ArtistId) as dr, percent_rank().over(order_by: .ArtistId) as pr, cume_dist().over(order_by: .ArtistId) as cd, ntile(2).over(order_by: .ArtistId) as nt, count().over(order_by: .ArtistId) as running)!;
Music.Track.where(.TrackId <= 5).select(.Name, count().over(partition_by: .AlbumId) as album_tracks, row_number().over(partition_by: .AlbumId, order_by: .Milliseconds.desc()) as pos)!;
```

For the three artists, `row_number` gives `1 2 3`, `prev` is empty for the first row and `next`
is empty for the last.

### F.13 Keywords that build values and queries

These are not functions, but you will look for them here.

| Form | What it does | More |
|---|---|---|
| `fn f(p: T) = q;` | A template: a function that returns a query and is inlined where called. | §13.1 |
| `fn f(p: T) = q!;` | An exported function: a named, prepared statement with parameters. | §13.2 |
| `alias name = expr;` | A name for an expression or query, replaced inline. No SQL of its own. | §12 |
| `let name = q;` | A named query, written as a CTE (a named subquery) of the statements that use it. `let rec` makes it recursive. | §12.1, §12.2 |
| `if c { a } else { b }` | A value chosen by a condition (SQL `CASE`). | §8.9 |
| `match x { v => a, _ => b }` | A value chosen by comparing `x` with several cases (SQL `CASE`). | §8.9 |
| `Db.values([{ … }, …])` | A small table of constants, written in the query. | §12.4 |
| `raw<T>("sql", slots…)` | A piece of SQL you write yourself, with values only in bound `{}` slots. | §8.12 |
| `#allow(lint, "reason")` | Silences one lint for the next item, with a recorded reason. | §16.4 |

```yql
alias long = .Milliseconds > 300000;
let big = Music.Track.where(.Milliseconds > 600000).select(.TrackId, .Name);

fn tracks_longer_than(ms: i64) = Music.Track.where(.Milliseconds > ms);
fn long_names(ms: i64) = tracks_longer_than(ms).select(.Name).limit(10)!;

Music.Track.where(long).select(.TrackId, if .Milliseconds > 600000 { "long" } else { "short" } as kind).limit(3)!;
Music.Track.where(.TrackId < 4).select(match .MediaTypeId { 1 => "mpeg", 2 => "protected", _ => "other" } as media)!;
big.where(.TrackId < 1000).select(.Name)!;
```

---

