Feature: a [sources] entry can be a folder inside the project (#101)
  ADR 11, points 9 and 10. `lvpm import` extracting a .vipc and the
  `lvpm cache add` hint are the next slices.

  A `{ path = "<folder>" }` source is read live: its archives are checked
  against the lock's SHA-256 and nothing is copied into the cache as an entry.
  It takes part in first-source-wins, can be pinned, and ranks ahead of
  `sources.local`.

  Background:
    Given a project with labview "2024" and no source

  Scenario: a folder in the project is a source
    Given the project folder "deps" holds "alpha" 1.0
    And lvpm.toml has the path source "vendored" for "deps"
    And the project depends on "alpha" "*"
    When I run "lvpm lock"
    Then the command succeeds
    And lvpm.lock takes "alpha" 1.0 with its SHA-256

  Scenario: a clone syncs from the folder with an empty cache and no settings
    Given the project folder "deps" holds "alpha" 1.0
    And lvpm.toml has the path source "vendored" for "deps"
    And the project depends on "alpha" "*"
    And I have run "lvpm lock"
    And the project is cloned to "clone" with an empty cache and no sources.local
    When I run "lvpm sync --prefix dest" in the clone
    Then the command succeeds
    And "alpha" 1.0 is installed in the clone

  Scenario: an archive changed in the folder fails the sync before any change
    Given the project folder "deps" holds "alpha" 1.0
    And lvpm.toml has the path source "vendored" for "deps"
    And the project depends on "alpha" "*"
    And I have run "lvpm lock"
    And "deps/alpha-1.0.vip" is replaced by other bytes
    When I run "lvpm sync --prefix dest"
    Then the command fails
    And the error says "does not match"
    And dest holds no installed package

  Scenario: a path source hides a later source (first-source-wins)
    Given the project folder "deps" holds "alpha" 1.0
    And the project folder "more" holds "alpha" 2.0
    And lvpm.toml has the path source "vendored" for "deps"
    And lvpm.toml has the path source "second" for "more"
    And the project depends on "alpha" "2.0"
    When I run "lvpm lock"
    Then the command fails
    And the error says "alpha"

  Scenario: a dependency can pin a path source
    Given the project folder "deps" holds "alpha" 1.0
    And the project folder "more" holds "alpha" 2.0
    And lvpm.toml has the path source "vendored" for "deps"
    And lvpm.toml has the path source "second" for "more"
    And the project depends on "alpha" "*" pinned to "second"
    When I run "lvpm lock"
    Then the command succeeds
    And lvpm.lock takes "alpha" 2.0 with its SHA-256

  Scenario Outline: a path that is not a folder inside the project is refused
    Given the project folder "deps" holds "alpha" 1.0
    And lvpm.toml has the path source "vendored" for "<path>"
    When I run "lvpm lock"
    Then the command fails
    And the error says "<reason>"
    And the error says "sources.local"
    And the error says "lvpm cache add"

    Examples:
      | path           | reason             |
      | C:/pkgs        | inside the project |
      | ../shared/deps | inside the project |
      | deps/alpha-1.0.vip | a folder       |

  Scenario: a missing folder fails naming it
    Given lvpm.toml has the path source "vendored" for "deps"
    When I run "lvpm lock"
    Then the command fails
    And the error says "deps"

  Scenario: changing a path source's folder makes the lock stale
    Given the project folder "deps" holds "alpha" 1.0
    And the project folder "vendor" holds "alpha" 1.0
    And lvpm.toml has the path source "vendored" for "deps"
    And the project depends on "alpha" "*"
    And I have run "lvpm lock"
    When lvpm.toml names the path source "vendored" for "vendor"
    And I run "lvpm lock --check"
    Then the command fails
    And the error says "out of date"

  Scenario: the project's folder beats a per-user folder
    Given the local folder holds "alpha" 2.0
    And the project folder "deps" holds "alpha" 1.0
    And lvpm.toml has the path source "vendored" for "deps"
    And the project depends on "alpha" "*"
    When I run "lvpm lock"
    Then the command succeeds
    And lvpm.lock takes "alpha" 1.0 with its SHA-256

  Scenario: a path source outranks a hosted source listed before it
    Given a project with labview "2024" whose [sources] are "first" then "second"
    And "first" lists "alpha" 2.0
    And the project folder "deps" holds "alpha" 1.0
    And lvpm.toml has the path source "vendored" for "deps"
    And the project depends on "alpha" "*"
    When I run "lvpm lock"
    Then the command succeeds
    And lvpm.lock takes "alpha" 1.0 with its SHA-256

  Scenario: subfolders and other files in the folder are not listed
    Given the project folder "deps/sub" holds "alpha" 1.0
    And the project folder "deps" holds "beta" 1.0
    And the project folder "deps" holds a file "notes.txt"
    And lvpm.toml has the path source "vendored" for "deps"
    And the project depends on "alpha" "*"
    When I run "lvpm lock"
    Then the command fails
    And the error says "alpha"
