# Decisions

Decisions that explain why the project is the way it is. Each record is one short page: the decision, the reasons and what was rejected. How Wissetty works is described in the [documentation](../README.md), not here.

The files are sorted by the date of the decision, and each one says whether it is still in force. This lists them with their status:

```bash
grep '^- \*\*Status' docs/decisions/[0-9]*.md
```

The first 50 records have a number before the date. New ones have none, and there is no table of all records, because every branch with a decision would change the same lines.

## Add a record

1. Create `YYYY-MM-DD-topic.md` with the date on which the decision was made, not the date of the file.
2. Start it like this:

   ```markdown
   # Title

   - **Date:** YYYY-MM-DD
   - **Status:** in force
   - **Source:** link to the pull request or issue in which it was decided
   ```

   Then come the sections `Decision`, `Reasons`, `Rejected` and, if there are any, `Consequences`. You know the number of the pull request once it is open, so add the link in a later commit.

Other pages refer to a record with a link and its title or topic.

## Change a decision

Do not rewrite the old record. Add a new one, and set the status of the old one to `replaced by` and a link to the new one. Corrections that do not change the decision, such as a broken link, are made in place.
