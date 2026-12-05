Feature: A direct uninstall follows the dependencies in the install records (#57)

  Upstream's e2e suite (e2e/src/local.rs) checks these in a venv inside NI's
  LabVIEW image. None of them needs LabVIEW to run: the venv here is on an
  empty stand-in installation, so they run on every cargo test, on Windows
  and Linux. `--no-project` keeps the uninstall direct: lvpm.toml is not
  edited, though a venv's project still protects what it declares.

  Background:
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And these local packages, each placing fixture.txt in its own vi.lib folder:
      | name             | requires              |
      | lvpm_e2e_root    | lvpm_e2e_private>=1.0 |
      | lvpm_e2e_private | lvpm_e2e_shared       |
      | lvpm_e2e_other   | lvpm_e2e_shared       |
      | lvpm_e2e_shared  |                       |
    And "lvpm install lvpm_e2e_root --no-relink --no-project" has succeeded
    And "lvpm install lvpm_e2e_other --no-relink --no-project" has succeeded

  Scenario: the install records hold the dependency graph
    Then the install records list these dependencies:
      | name             | dependencies     |
      | lvpm_e2e_root    | lvpm_e2e_private |
      | lvpm_e2e_private | lvpm_e2e_shared  |
      | lvpm_e2e_other   | lvpm_e2e_shared  |
      | lvpm_e2e_shared  |                  |
    And the venv holds "lvpm_e2e_root/vi.lib/lvpm_e2e_root/fixture.txt"
    And the venv holds "lvpm_e2e_shared/vi.lib/lvpm_e2e_shared/fixture.txt"

  Scenario: without a terminal, an uninstall with dependencies asks for --with-deps or --keep-deps
    When I run "lvpm uninstall lvpm_e2e_root --no-project"
    Then the exit code is 1
    And stderr says "--with-deps or --keep-deps"
    And the venv has install records for exactly lvpm_e2e_root, lvpm_e2e_private, lvpm_e2e_other, lvpm_e2e_shared

  Scenario: --keep-deps removes the package alone
    When I run "lvpm uninstall lvpm_e2e_root --keep-deps --no-project"
    Then the exit code is 0
    And the venv has install records for exactly lvpm_e2e_private, lvpm_e2e_other, lvpm_e2e_shared
    And the venv holds no files of "lvpm_e2e_root"
    And the venv holds "lvpm_e2e_private/vi.lib/lvpm_e2e_private/fixture.txt"

  Scenario: --with-deps removes what only the package needed and keeps a shared dependency
    When I run "lvpm uninstall lvpm_e2e_root --with-deps --no-project"
    Then the exit code is 0
    And stderr says "keeping lvpm_e2e_shared: still required by lvpm_e2e_other"
    And the venv has install records for exactly lvpm_e2e_other, lvpm_e2e_shared
    And the venv holds no files of "lvpm_e2e_private"
    And the venv holds "lvpm_e2e_shared/vi.lib/lvpm_e2e_shared/fixture.txt"

  Scenario: a package another one requires is refused, naming --force
    Given "lvpm uninstall lvpm_e2e_root --with-deps --no-project" has succeeded
    When I run "lvpm uninstall lvpm_e2e_shared --keep-deps --no-project"
    Then the exit code is 1
    And stderr says "required by installed packages: lvpm_e2e_other"
    And stderr says "--force"
    And the venv has install records for exactly lvpm_e2e_other, lvpm_e2e_shared

  Scenario: --force removes a required package and says it was required
    Given "lvpm uninstall lvpm_e2e_root --with-deps --no-project" has succeeded
    When I run "lvpm uninstall lvpm_e2e_shared --keep-deps --force --no-project"
    Then the exit code is 0
    And stderr says "required by installed packages: lvpm_e2e_other"
    And the venv has install records for exactly lvpm_e2e_other
    And the venv holds no files of "lvpm_e2e_shared"

  Scenario: an old record without a dependency list refuses a removal that needs it, and list still reads it
    Given the install record of "lvpm_e2e_other" has no dependency list
    When I run "lvpm uninstall lvpm_e2e_root --with-deps --no-project"
    Then the exit code is 1
    And stderr says "dependency list required"
    And the venv has install records for exactly lvpm_e2e_root, lvpm_e2e_private, lvpm_e2e_other, lvpm_e2e_shared
    When I run "lvpm list"
    Then the exit code is 0

  Scenario Outline: a direct uninstall keeps what the venv's lvpm.toml declares, in <table>
    Given lvpm.toml declares "lvpm_e2e_private" in [<table>]
    When I run "lvpm uninstall lvpm_e2e_root --with-deps --no-project"
    Then the exit code is 0
    And stderr says "keeping lvpm_e2e_private: declared in lvpm.toml"
    And stderr says "keeping lvpm_e2e_shared: required by a package declared in lvpm.toml"
    And the venv has install records for exactly lvpm_e2e_private, lvpm_e2e_other, lvpm_e2e_shared
    When I run "lvpm uninstall lvpm_e2e_private --keep-deps --no-project"
    Then the exit code is 0
    And stderr says "lvpm_e2e_private is declared in lvpm.toml"
    And the venv has install records for exactly lvpm_e2e_other, lvpm_e2e_shared

    Examples:
      | table                  |
      | dependencies           |
      | dependency-groups.test |

  Scenario: a backslashed Target Dir lands in real subfolders
    Given a local package "lvpm_e2e_backslash" whose Target Dir is "<vi.lib>\lvpm_e2e_backslash\sub"
    When I run "lvpm install lvpm_e2e_backslash --no-relink --no-project"
    Then the exit code is 0
    And the venv holds "lvpm_e2e_backslash/vi.lib/lvpm_e2e_backslash/sub/fixture.txt"

  Scenario: uninstall --all leaves the venv with nothing installed
    When I run "lvpm uninstall --all"
    Then the exit code is 0
    And the venv has no install records
    And the venv holds no files of "lvpm_e2e_root"
    And the venv holds no files of "lvpm_e2e_shared"
    When I run "lvpm list"
    Then the exit code is 0
    And stdout has the line "lvpm has installed nothing into this target"
