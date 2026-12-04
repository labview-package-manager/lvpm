Feature: an import hides no other source and is never a source (#100)
  ADR 11, points 1 to 4 and 6. Point 5's warning for one version imported
  twice with different bytes is not built yet.

  An archive imported with `lvpm cache add` adds a version to its name and hides nothing: the versions a name can be locked at
  are the first declared source's, plus the imported versions it does not
  list. A declared source wins for a version both list. The lock records no
  source (ADR 10), so what an import changes shows in which version and which
  bytes the lock holds, and in what lvpm says while locking.

  The public indexes cannot be served here; "hides no public index" is a unit
  test of first_source_wins in index.rs.

  Background:
    Given a project with labview "2024" whose [sources] are "first" then "second"

  Scenario: an import no source lists is locked, and the warning names its file
    Given "alpha" 1.0 was imported with "lvpm cache add" from "pkgs/alpha-1.0.vip"
    And the project depends on "alpha" "*"
    When I run "lvpm lock"
    Then the command succeeds
    And lvpm.lock takes "alpha" 1.0 with its SHA-256
    And the output names "pkgs/alpha-1.0.vip" as the file only this machine has

  Scenario: a version only a source lists is locked although an import holds another
    Given "alpha" 1.0 was imported with "lvpm cache add" from "pkgs/alpha-1.0.vip"
    And "first" lists "alpha" 2.0
    And the project depends on "alpha" "2.0"
    When I run "lvpm lock"
    Then the command succeeds
    And lvpm.lock takes "alpha" 2.0 from "first"
    And the output does not name "pkgs/alpha-1.0.vip"

  Scenario: an imported version newer than every source is locked, with the warning
    Given "gamma" 1.5 was imported with "lvpm cache add" from "pkgs/gamma-1.5.vip"
    And "first" lists "gamma" 1.0
    And the project depends on "gamma" "*"
    When I run "lvpm lock"
    Then the command succeeds
    And lvpm.lock takes "gamma" 1.5 with its SHA-256
    And the output names "pkgs/gamma-1.5.vip" as the file only this machine has

  Scenario: a version an import and a source both list is locked from the source and installed from the cache
    Given "alpha" 2.0 was imported with "lvpm cache add" from "pkgs/alpha-2.0.vip"
    And "first" lists "alpha" 2.0
    And the project depends on "alpha" "*"
    When I run "lvpm install --prefix dest"
    Then the command succeeds
    And lvpm.lock takes "alpha" 2.0 from "first"
    And "alpha" 2.0 is installed with the locked SHA-256
    And no archive was downloaded
    And the output does not name "pkgs/alpha-2.0.vip"

  Scenario: an import that is gone from cache and disk fails saying it may have been a file only the locking machine had
    Given "alpha" 1.0 was imported with "lvpm cache add" from "pkgs/alpha-1.0.vip"
    And the project depends on "alpha" "*"
    And I have run "lvpm lock"
    And the cache is empty
    And "pkgs/alpha-1.0.vip" is deleted
    When I run "lvpm sync --prefix dest"
    Then the command fails naming "alpha" 1.0 and its SHA-256
    And the error says "may exist only as a file imported on the machine that locked it"
    And the error says "lvpm cache add <file>"
