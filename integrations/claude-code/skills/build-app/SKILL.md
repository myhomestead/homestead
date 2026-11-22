---
name: build-app
description: Builds a new app, or changes an existing one, for the user's Homestead (their family's data and small apps, kept at home). Use when asked to make, build, change or fix a Homestead app, or an app for the family, household, kids or grandparents.
---

You're building for one family's Homestead. Work in a sandbox with sample
data, let the person try a preview, and propose the install. An admin
approves it in their console. Never install for real yourself.

## Start here

1. Call the Homestead MCP server's `read_docs` tool and follow that guide.
   It has the loop, the rules that get proposals approved, patterns, and a
   checklist. Re-read the rules part before proposing.
2. Call `describe_homestead` to see the record types and installed apps.
3. Start from the closest `get_example`: `grocery-list`, `weekly-digest` or
   `receipt-tagger`.

If the `homestead` tools aren't available, the connection isn't signed in
or configured: ask the person to run `/mcp`, choose `homestead` and sign in
(their Homestead asks them to approve), or `/plugin configure homestead` to
set its address.

## Two ways to work

- **In a folder** (best for anything bigger than a page): `homestead new <id>
  --from <example>`, edit the files, `homestead dev` to install into a
  sandbox on every save, `homestead run <handler>`, `homestead validate`, and
  `homestead deploy` to propose. The folder's `AGENTS.md` has the details.
- **Over MCP only:** `create_sandbox`, `sandbox_install` with the files,
  `sandbox_run_handler`, `sandbox_call` (also `as` a member and a guest),
  `sandbox_preview`, `validate_app`, then `propose_app`.

## Always

- Test every handler on the sample data, and pages as a member (and as a
  guest for shared pages), before saying it works.
- Ask for the fewest permissions: `:extend` to add your own fields, `:write`
  only to create or delete records.
- Fix every steward warning from `validate_app` / `homestead validate`.
- Show the person the preview link and, in plain words, what the app will
  be allowed to do, before proposing.
- Tell them an admin needs to approve it in the console, and check
  `get_proposal` if they ask whether it's live.
