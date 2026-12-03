Feature: a venv install's output is as short as 0.3.1's (#99)

  lvpm 0.3.1 made a venv install print less: totals instead of every file, one
  count of the held-back hooks, timings, no news about the default relink. The
  fork's renderer replaced that code, and #99 lists what did not carry over.
  These scenarios hold the output to it. None needs LabVIEW: the venv is on an
  empty stand-in installation.

  Where #99's scenario text is stale, these follow the code: a venv runs no
  hooks at all (hook_policy), so the count line carries no `hooks = "run"`
  hint, and `lvpm list` is where the held-back hooks are named.

  Scenario: linkfix after an install prints totals, not every file
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_lf_fixture" with three libraries that linkfix changes
    When I run "lvpm install lvpm_lf_fixture --no-project"
    Then the exit code is 0
    And the output has a line matching "^3 LabVIEW files looked at in [0-9.]+s: 3 changed"
    And the output has no line matching "One\.lvlib|Two\.lvlib|Three\.lvlib"
    And the venv's log has a linkfix_file_changed event for each of "One.lvlib", "Two.lvlib" and "Three.lvlib"

  Scenario: lvpm linkfix --verbose still names every file
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a tree of three libraries that linkfix changes in "tree/vi.lib"
    When I run "lvpm linkfix --tree <WORK>/tree --verbose"
    Then the exit code is 0
    And the output has a line matching "One\.lvlib"
    And the output has a line matching "Two\.lvlib"
    And the output has a line matching "Three\.lvlib"

  Scenario: a venv LabVIEW that does not start still leaves the closing notes
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_shadow_fixture" placing fixture.txt and a VI in its vi.lib folder
    And the stand-in LabVIEW has its own copy of "lvpm_shadow_fixture"'s Fixture.vi
    When I run "lvpm install lvpm_shadow_fixture --no-project --relink"
    Then the exit code is 1
    And the output has a line matching "^Error: launching "
    And the output has a line matching "^warning: LabVIEW 2099 has its own copy of 1 package in this venv"
    And the output has a line matching "^next: `lvpm launch` starts LabVIEW"

  # Current behaviour; the hook-policy slice (hooks = "run" honoured in a venv)
  # will change this scenario.
  Scenario: held-back post-install hooks end with one count that points at lvpm list
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_hook_one" that declares a PostInstall hook and requires "lvpm_hook_two"
    And a local package "lvpm_hook_two" that declares a PostInstall hook and requires ""
    When I run "lvpm install lvpm_hook_one --no-project"
    Then the exit code is 0
    And the output has a line matching "^2 post-install hook\(s\) not run \(a venv runs no hooks\); `lvpm list` shows which$"
    And the output has no line matching "hooks not run"
    And the output has no line matching "hooks = \"run\""
    And the venv's log names "lvpm_hook_one" and "lvpm_hook_two" in its venv_hooks_not_run event

  Scenario: the install says how long it took
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_lf_fixture" with three libraries that linkfix changes
    When I run "lvpm install lvpm_lf_fixture --no-project"
    Then the exit code is 0
    And the output has a line matching "^done\. 3 files written in [0-9.]+s\.$"
    And the output has a line matching "^install took [0-9.]+s$"

  Scenario: a linkfix install does not mention LabVIEW's relink
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_lf_fixture" with three libraries that linkfix changes
    When I run "lvpm install lvpm_lf_fixture --no-project"
    Then the exit code is 0
    And the output has a line matching "^done\. 3 files written"
    And the output has no line matching "relink: skipped"

  Scenario: venv status names the venv's log
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    When I run "lvpm venv status"
    Then the exit code is 0
    And the output has a line matching "^  log {12}\S"
    And the log line names an existing file

  Scenario: list marks only the packages LabVIEW relinked
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_linked" placing fixture.txt in its vi.lib folder
    And a local package "lvpm_plain" placing fixture.txt in its vi.lib folder
    And "lvpm install lvpm_linked --no-relink --no-project" has succeeded
    And "lvpm install lvpm_plain --no-relink --no-project" has succeeded
    And the install record of "lvpm_linked" says LabVIEW relinked it
    When I run "lvpm list"
    Then the exit code is 0
    And the "lvpm_linked" line says "relinked" and the "lvpm_plain" line does not
    And the output has no line matching "NOT relinked"

  Scenario: a retried download says so, and the package is installed
    Given a venv on a stand-in LabVIEW, for a project that reads the loopback feed
    When I run "lvpm install alpha --no-project" while the feed refuses the first archive request
    Then the exit code is 0
    And the output has a line matching "^download of alpha 2\.0 failed \(.+\); retrying in [0-9]+s$"
    And the venv has install records for exactly alpha

  Scenario: an install record that does not read is named, and the others are listed
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And a local package "lvpm_good" placing fixture.txt in its vi.lib folder
    And a local package "lvpm_broken" placing fixture.txt in its vi.lib folder
    And "lvpm install lvpm_good --no-relink --no-project" has succeeded
    And "lvpm install lvpm_broken --no-relink --no-project" has succeeded
    And the install record of "lvpm_broken" is not valid JSON
    When I run "lvpm list"
    Then the output has a line matching "^! ignoring .*lvpm_broken\.json: "
    And the output has a line matching "^lvpm_good "
