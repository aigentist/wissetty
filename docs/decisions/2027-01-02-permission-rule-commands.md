# Permission rules are removed in a picker, by value

- **Date:** 2027-01-02
- **Status:** in force
- **Source:** [#464](https://github.com/aigentist/wissetty/issues/464)

## Decision

- `permissions` lists the rules, `permissions-edit` opens the file and `permissions-remove` removes one rule. Each is a command of its own.
- A rule to remove is chosen in a picker and confirmed, with "no" as the default. It is then looked up by its value in the file as it is at that moment. If it is no longer there, nothing is written.
- The list never creates `permissions.yaml`. Editing creates it with the default rules.
- The confirmation and the porcelain output show patterns as JSON.

## Reasons

- The file can change while the question is open, for example through "Accept and Remember" in another session. A position could then mean another rule, and removing the wrong `deny` rule widens what runs without a question.
- A list that changes nothing is safe to run and can be used in scripts.
- A remembered command comes from the model and can contain spaces at the end, line breaks and control characters. JSON shows them exactly.

## Rejected

- Removing a rule by its number, for the reason above.
- Removing from the list itself, as in a menu: the list could then not be used in scripts.
- Removing a part of an `all`, `any` or `not` group: the rest can mean something else. The editor is there for this.

## Consequences

- A rule cannot be removed from a script.
- Removing a rule writes the file again and loses its comments, as "Accept and Remember" does. The confirmation says so.
