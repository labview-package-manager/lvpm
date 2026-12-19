Feature: lvpm cache list shows what the cache holds and where it came from
  labview-package-manager/lvpm#98, ADR 11 points 13 and 14.

  Background:
    Given a project with labview "2024" whose [sources] are "first" then "second"

  Scenario: every entry is listed with its kind and origin
    Given "alpha" 1.0 was imported with "lvpm cache add"
    And "gamma" 1.0 was downloaded into the cache from "first"
    When I run "lvpm cache list"
    Then the command succeeds
    And the output has a line naming "alpha", "1.0", "imported" and the file "alpha" 1.0 was imported from
    And the output has a line naming "gamma", "1.0", "downloaded" and the URL of "gamma" 1.0 on "first"
    And the last line counts 2 entries and 2 archives

  Scenario: entries are sorted by name and version
    Given "alpha" 2.0 was imported with "lvpm cache add"
    And "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache list"
    Then "alpha" 1.0 is listed before "alpha" 2.0

  Scenario: a name filters the list
    Given "alpha" 1.0 was imported with "lvpm cache add"
    And "gamma" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache list alpha"
    Then the output names "alpha" and not "gamma"

  Scenario: one archive in two entries is counted once
    Given "alpha" 1.0 was downloaded into the cache from "first"
    And "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache list"
    Then the output has 2 entry lines
    And the last line counts 2 entries and 1 archive

  Scenario: an empty cache
    Given an empty cache
    When I run "lvpm cache list"
    Then the command succeeds
    And the output says the cache holds no packages

  Scenario: no package of that name
    Given "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache list nothing"
    Then the command succeeds
    And the output says the cache holds no package "nothing"

  Scenario: an archive no entry refers to is counted, and has no line
    Given sync kept the archive of "gamma" 1.0 from a local folder
    And "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache list"
    Then the output has no line for "gamma"
    And the last line counts 1 entry, 1 archive and 1 archive held for sync

  Scenario: --json gives each entry with its SHA-256, and the archives held for sync
    Given "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache list --json"
    Then the JSON result lists "alpha" 1.0 as "imported" with its SHA-256 and the file it was imported from
    And the JSON result counts 0 archives held for sync
