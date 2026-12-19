Feature: the error for a hidden version names the later source (#100)
  ADR 11, point 7. A later source never adds versions (ADR 4), so a version
  only it lists is out of reach. The failure says which source lists it and
  how to take it from there, and does not tell the user to change the version
  they asked for.

  A later source that is a public default has no `[sources]` name, so it
  cannot be pinned and the message names it without a pin. The acceptance
  harness cannot serve the public indexes: that case is a unit test of the
  fact in ops/lock.rs.

  Background:
    Given a project with labview "2024" whose [sources] are "first" then "second"

  Scenario: the failure names the later source that lists the version and the pin that takes it
    Given "first" lists "alpha" 1.0
    And "second" lists "alpha" 2.0
    And the project depends on "alpha" ">=2.0"
    When I run "lvpm lock"
    Then the command fails naming "first"
    And the error says "\"second\" lists alpha"
    And the error says "index = \"second\""
    And the error says "pin alpha with index = \"second\""
    And the error does not mention "change one of these"
    And no lvpm.lock is written

  Scenario: a version no source lists fails without naming a later source
    Given "first" lists "alpha" 1.0
    And "second" lists "alpha" 1.0
    And the project depends on "alpha" ">=2.0"
    When I run "lvpm lock"
    Then the command fails naming "first"
    And the error says "change one of these"
    And the error does not mention "lists alpha"
    And no lvpm.lock is written

  Scenario: a pinned name still fails naming its own source and no other
    Given "first" lists "alpha" 1.0
    And "second" lists "alpha" 2.0
    And the project depends on "alpha" ">=2.0" pinned to "first"
    When I run "lvpm lock"
    Then the command fails naming "first"
    And the error says "its pinned source"
    And the error does not mention "lists alpha"
    And the error does not mention "pin alpha"
    And no lvpm.lock is written
