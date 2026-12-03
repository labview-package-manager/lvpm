Feature: lvpm.lock does not record where a package came from
  A package is its name, its version and its SHA-256. Where the bytes come from
  is configuration, and it lives in lvpm.toml (ADR 10). The lock is format 3.

  Background:
    Given a project with labview "2024" whose [sources] are "first" then "second"

  Scenario: a locked package has no source
    Given "first" lists "alpha" 1.0
    And the project depends on "alpha" "*"
    When I run "lvpm lock"
    Then lvpm.lock takes "alpha" 1.0 with its SHA-256
    And lvpm.lock's package "alpha" has no "source"
    And lvpm.lock is format 3 and no package has a source

  Scenario: a package from a local folder is locked like any other
    Given the local folder holds "alpha" 1.0
    And the project depends on "alpha" "*"
    When I run "lvpm lock"
    Then lvpm.lock takes "alpha" 1.0 from "local"
    And lvpm.lock's package "alpha" has no "source"
    And lvpm.lock names no folder of this machine

  Scenario: sync takes the archive from any source when its SHA-256 matches
    Given "first" lists "alpha" 1.0
    And the project depends on "alpha" "*" and lvpm.lock is current
    And "first" no longer lists "alpha" 1.0
    And "second" lists "alpha" 1.0
    And the package cache is empty
    When I run "lvpm sync --prefix dest"
    Then "alpha" 1.0 is installed with the locked SHA-256

  Scenario: an archive with other bytes is refused, whichever source lists it
    Given "first" lists "alpha" 1.0
    And the project depends on "alpha" "*" and lvpm.lock is current
    And the package cache is empty
    And "first" serves an "alpha" 1.0 with other bytes
    When I run "lvpm sync --prefix dest"
    Then the command fails saying the archive of "alpha" 1.0 does not match lvpm.lock

  Scenario: a lock written before this is read, and rewritten by lvpm lock
    Given "first" lists "alpha" 1.0
    And the project depends on "alpha" "*" and lvpm.lock is current
    And lvpm.lock is rewritten as format 2, with a source on every package
    When I run "lvpm sync --prefix dest --locked"
    Then the command succeeds
    When I run "lvpm sync --prefix dest --frozen"
    Then the command succeeds
    When I run "lvpm lock --check"
    Then the exit code is non-zero and stderr says the lock format is outdated
    When I run "lvpm lock"
    Then lvpm.lock is format 3 and no package has a source

  Scenario: a plain sync writes a lock of format 2 again as format 3
    Given "first" lists "alpha" 1.0
    And the project depends on "alpha" "*" and lvpm.lock is current
    And lvpm.lock is rewritten as format 2, with a source on every package
    When I run "lvpm sync --prefix dest"
    Then the command succeeds
    And lvpm.lock is format 3 and no package has a source
