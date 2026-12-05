Feature: lvpm import extracts a .vipc into a folder inside the project (#101)
  ADR 11, point 11. A .vipc is read once, by `lvpm import` (and `lvpm init --from`,
  which the s10a feature and the unit tests of ops/init.rs cover).
  Its archives go into a folder of the project that `[sources]` names, so every
  clone has them. Nothing goes into the cache. A .vipc is not a source.

  Background:
    Given a project with labview "2024" and no source

  Scenario: importing a .vipc with archives extracts them next to it
    Given the project file "deps/p.vipc" holds "alpha" 1.0
    When I run "lvpm import deps/p.vipc"
    Then the command succeeds
    And the project folder "deps" holds "alpha-1.0.vip"
    And lvpm.toml has a path source for "deps"
    And the project depends on "alpha"
    And the cache holds no entry for "alpha"
    And the error says "deps/alpha-1.0.vip"
    And the error says "no longer needed"

  Scenario: the imported folder is a source a lock reads
    Given the project file "deps/p.vipc" holds "alpha" 1.0
    And I have run "lvpm import deps/p.vipc"
    When I run "lvpm lock"
    Then the command succeeds
    And lvpm.lock takes "alpha" 1.0 with its SHA-256

  Scenario: importing a .vipc without archives adds no source
    Given the project file "deps/p.vipc" names "alpha" 1.0 without holding it
    When I run "lvpm import deps/p.vipc"
    Then the command succeeds
    And the project depends on "alpha"
    And lvpm.toml has no path source

  Scenario: a .vipc outside the project is extracted into packages/
    Given the .vipc "p.vipc" kept outside the project holds "alpha" 1.0
    When I import the .vipc kept outside the project
    Then the command succeeds
    And the project folder "packages" holds "alpha-1.0.vip"
    And lvpm.toml has a path source for "packages"

  Scenario: a .vipc in the project's own folder is extracted into packages/
    Given the project file "p.vipc" holds "alpha" 1.0
    When I run "lvpm import p.vipc"
    Then the command succeeds
    And the project folder "packages" holds "alpha-1.0.vip"
    And lvpm.toml has a path source for "packages"

  Scenario: --extract-to chooses the folder
    Given the project file "deps/p.vipc" holds "alpha" 1.0
    When I run "lvpm import deps/p.vipc --extract-to vendor"
    Then the command succeeds
    And the project folder "vendor" holds "alpha-1.0.vip"
    And the project folder "deps" holds no "alpha-1.0.vip"
    And lvpm.toml has a path source for "vendor"

  Scenario Outline: --extract-to must be a folder inside the project
    Given the project file "deps/p.vipc" holds "alpha" 1.0
    When I run "lvpm import deps/p.vipc --extract-to <folder>"
    Then the command fails
    And the error says "inside the project"
    And lvpm.toml has no path source

    Examples:
      | folder   |
      | ../out   |

  Scenario: a different file of the same name stops the import
    Given the project file "deps/p.vipc" holds "alpha" 1.0
    And the project folder "deps" holds "alpha-1.0.vip" with other bytes
    When I run "lvpm import deps/p.vipc"
    Then the command fails
    And the error says "deps/alpha-1.0.vip"
    And lvpm.toml has no path source

  Scenario: the same file already there is kept and the import repeats
    Given the project file "deps/p.vipc" holds "alpha" 1.0
    And I have run "lvpm import deps/p.vipc"
    When I run "lvpm import deps/p.vipc"
    Then the command succeeds
    And lvpm.toml has one path source for "deps"

  Scenario: a dry run extracts nothing and writes nothing
    Given the project file "deps/p.vipc" holds "alpha" 1.0
    When I run "lvpm import deps/p.vipc --dry-run"
    Then the command succeeds
    And the project folder "deps" holds no "alpha-1.0.vip"
    And lvpm.toml has no path source
