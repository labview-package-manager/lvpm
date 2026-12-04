Feature: lvpm cache remove takes a package out of the cache
  labview-package-manager/lvpm#98, ADR 11 points 14 and 15.

  Background:
    Given a project with labview "2024" whose [sources] are "first" then "second"

  Scenario: removing an imported version makes it unavailable
    Given "alpha" 1.0 and "alpha" 2.0 were imported with "lvpm cache add"
    When I run "lvpm cache remove alpha@1.0"
    Then the command succeeds
    And the output names "alpha 1.0" and the file it was imported from
    And the cache holds "alpha" 2.0 and not "alpha" 1.0

  Scenario: a target named twice is removed once
    Given "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache remove alpha alpha@1.0"
    Then the command succeeds
    And the output counts "1 entry removed"
    And the cache holds no entry for "alpha"

  Scenario: a bare name removes every version
    Given "alpha" 1.0 and "alpha" 2.0 were imported with "lvpm cache add"
    When I run "lvpm cache remove alpha"
    Then the cache holds no entry for "alpha"

  Scenario: a downloaded package is removed and downloaded again when needed
    Given "first" lists "alpha" 2.0
    And "alpha" 2.0 was downloaded into the cache from "first"
    And the cache holds an archive with the SHA-256 of "alpha" 2.0
    When I run "lvpm cache remove alpha"
    Then the output names "alpha 2.0" and the URL it was downloaded from
    And the cache holds no entry for "alpha"
    And the cache holds no archive with the SHA-256 of "alpha" 2.0
    When dest is emptied
    And I run "lvpm sync --prefix dest"
    Then the command succeeds
    And the cache holds "alpha" 2.0 downloaded from "first"

  Scenario: a version both imported and downloaded loses both entries and its archive
    Given "alpha" 2.0 was downloaded into the cache from "first"
    And "alpha" 2.0 was imported with "lvpm cache add"
    And the cache holds an archive with the SHA-256 of "alpha" 2.0
    When I run "lvpm cache remove alpha@2.0 --yes"
    Then the cache holds no entry for "alpha"
    And the cache holds no archive with the SHA-256 of "alpha" 2.0

  Scenario: after removing an import the sources are used again
    Given "first" lists "alpha" 2.0
    And "alpha" 1.0 was imported with "lvpm cache add"
    And the project depends on "alpha" "*"
    When I run "lvpm cache remove alpha"
    And I run "lvpm lock"
    Then lvpm.lock takes "alpha" 2.0 from "first"

  Scenario: a version the lock can get only from the cache needs a yes
    Given "alpha" 1.0 was imported with "lvpm cache add" and no source lists it
    And the project depends on "alpha" "*" and lvpm.lock is current
    And lvpm.toml and lvpm.lock are noted
    When I run "lvpm cache remove alpha" with no terminal
    Then the command fails naming "lvpm.lock" and "next: lvpm cache remove alpha --yes"
    And the cache holds "alpha" 1.0
    And nothing changed

  Scenario: a downloaded copy the same command removes does not back the lock
    Given "first" lists "alpha" 2.0
    And "alpha" 2.0 was downloaded into the cache from "first"
    And "alpha" 2.0 was imported with "lvpm cache add"
    And the project depends on "alpha" "*" and lvpm.lock is current
    And lvpm.toml and lvpm.lock are noted
    When I run "lvpm cache remove alpha" with no terminal
    Then the command fails naming "lvpm.lock" and "next: lvpm cache remove alpha --yes"
    And the cache holds "alpha" 2.0
    And nothing changed

  Scenario: --json gives no terminal to ask in
    Given "alpha" 1.0 was imported with "lvpm cache add" and no source lists it
    And the project depends on "alpha" "*" and lvpm.lock is current
    And lvpm.toml and lvpm.lock are noted
    When I run "lvpm cache remove alpha --json" in a terminal and answer "y"
    Then the command fails naming "--json gives no terminal to ask in" and "--yes"
    And the cache holds "alpha" 1.0
    And nothing changed

  Scenario: --yes removes it anyway
    Given "alpha" 1.0 was imported with "lvpm cache add" and no source lists it
    And the project depends on "alpha" "*" and lvpm.lock is current
    And lvpm.toml and lvpm.lock are noted
    When I run "lvpm cache remove alpha --yes" with no terminal
    Then the command succeeds
    And the cache holds no entry for "alpha"
    And nothing changed

  Scenario: in a terminal it asks, and "n" changes nothing
    Given "alpha" 1.0 was imported with "lvpm cache add" and no source lists it
    And the project depends on "alpha" "*" and lvpm.lock is current
    And lvpm.toml and lvpm.lock are noted
    When I run "lvpm cache remove alpha" in a terminal and answer "n"
    Then the command fails naming "nothing was removed"
    And it asked "alpha 1.0"
    And the cache holds "alpha" 1.0
    And nothing changed

  Scenario: in a terminal, "y" removes it
    Given "alpha" 1.0 was imported with "lvpm cache add" and no source lists it
    And the project depends on "alpha" "*" and lvpm.lock is current
    When I run "lvpm cache remove alpha" in a terminal and answer "y"
    Then the command succeeds
    And it asked "alpha 1.0"
    And the cache holds no entry for "alpha"

  Scenario: an installed package stays installed
    Given "alpha" 1.0 was imported with "lvpm cache add"
    And dest has "alpha" 1.0 installed
    When I run "lvpm cache remove alpha"
    Then the command succeeds
    And the cache holds no entry for "alpha"
    And dest's lvpm-installed packages are exactly "alpha" 1.0

  Scenario: nothing matching changes nothing
    Given "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache remove alpha@9.0"
    Then the command fails naming "alpha 9.0"
    And the cache holds "alpha" 1.0

  Scenario: one name that matches nothing stops the whole command
    Given "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache remove alpha nothing"
    Then the command fails naming "package nothing"
    And the cache holds "alpha" 1.0

  Scenario: --json reports each removed entry
    Given "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache remove alpha --json"
    Then the JSON result lists "alpha" 1.0 as "imported" with its SHA-256 and the file it was imported from

  Scenario: a target with an empty version is refused
    Given "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache remove alpha@"
    Then the command fails naming "write name or name@version"
    And the cache holds "alpha" 1.0
