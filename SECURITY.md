# Security policy

yqlc promises that the SQL it generates is safe: parameters are always bound, identifiers are static,
and every value is what its type says or the statement fails. A way to break one of these promises is a security bug.

## Reporting a vulnerability

Do not open a public issue. Report it privately through the repository's
**Security** tab ("Report a vulnerability"), or contact the maintainer at https://github.com/phdgamer0.

Include the `.yql` source, the generated SQL, the database schema it ran against, and what went wrong.
You get an answer within 7 days.

## Supported versions

Only the latest release gets security fixes.
