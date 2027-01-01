# Decisions have no number

- **Date:** 2027-01-01
- **Status:** in force
- **Source:** [#469](https://github.com/aigentist/wissetty/pull/469)

## Decision

A new decision record is named by its date and topic. It has no number, and no page lists all records. The first 50 records keep their numbers.

## Reasons

- Branches that are open at the same time took the same next number. After every merge, the others had to rename their record and change the links to it.
- Every new record added a row at the end of the same table, so these branches had a merge conflict in `docs/decisions/README.md` even with different numbers.
- The date in the name keeps the order, and the status is in the record itself.

## Rejected

- **The number of the issue or pull request as the number of the record.** The numbers would differ, but the table would still conflict.
- **A table that a script creates.** The created file would conflict in the same way.
- **New names for the old records.** Links in code, issues and pull requests would break for no gain.
