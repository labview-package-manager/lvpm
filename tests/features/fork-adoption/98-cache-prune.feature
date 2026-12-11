Feature: lvpm cache prune removes the archives no entry refers to
  labview-package-manager/lvpm#98, ADR 11 point 15.

  Background:
    Given a project with labview "2024" whose [sources] are "first" then "second"

  Scenario: prune removes archives no entry refers to
    Given sync kept the archive of "gamma" 1.0 from a local folder
    And "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache prune"
    Then the command succeeds
    And the output counts "removed 1 archive,"
    And the cache holds no archive with the SHA-256 of "gamma" 1.0
    And the cache holds "alpha" 1.0

  Scenario: an archive an entry refers to stays
    Given "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache prune"
    Then the output counts "removed 0 archives,"
    And the cache holds "alpha" 1.0
    And the cache holds an archive with the SHA-256 of "alpha" 1.0
    When I run "lvpm cache list"
    Then the last line counts 1 entry and 1 archive

  Scenario: an empty cache has nothing to prune
    Given an empty cache
    When I run "lvpm cache prune"
    Then the command succeeds
    And the output counts "removed 0 archives,"

  Scenario: prune touches no installed package, lvpm.toml or lvpm.lock
    Given sync kept the archive of "gamma" 1.0 from a local folder
    And lvpm.toml and lvpm.lock are noted
    When I run "lvpm cache prune"
    Then the command succeeds
    And nothing changed
    And dest's lvpm-installed packages are exactly "gamma" 1.0

  Scenario: a pruned archive the lock needs comes back with the next sync
    Given sync kept the archive of "gamma" 1.0 from a local folder
    When I run "lvpm cache prune"
    Then the command succeeds
    And the output counts "removed 1 archive,"
    When dest is emptied
    And I run "lvpm sync --prefix dest"
    Then the command succeeds
    And dest's lvpm-installed packages are exactly "gamma" 1.0

  Scenario: --json gives the archives deleted
    Given sync kept the archive of "gamma" 1.0 from a local folder
    When I run "lvpm cache prune --json"
    Then the JSON result counts 1 archives deleted
