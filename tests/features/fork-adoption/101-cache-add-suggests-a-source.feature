Feature: lvpm cache add of a folder inside the project suggests a path source (#101)
  ADR 11, point 12. `lvpm cache add` is a machine-level command: it never edits
  lvpm.toml. When the path is inside the current project it imports as always and
  prints the `[sources]` line a clone needs.

  Background:
    Given a project with labview "2024" and no source

  Scenario: a folder inside the project is imported and the source line is printed
    Given the project folder "deps" holds "alpha" 1.0
    When I run "lvpm cache add deps"
    Then the command succeeds
    And the cache holds "alpha" 1.0
    And the error says "[sources]"
    And the error says "deps = { path = \"deps\" }"
    And lvpm.toml has no path source

  Scenario: a file inside the project suggests its folder
    Given the project folder "deps" holds "alpha" 1.0
    When I run "lvpm cache add deps/alpha-1.0.vip"
    Then the command succeeds
    And the error says "deps = { path = \"deps\" }"
    And lvpm.toml has no path source

  Scenario: a folder outside the project suggests nothing
    Given the folder "pkgs" outside the project holds "alpha" 1.0
    When I import the folder "pkgs" outside the project with "lvpm cache add"
    Then the command succeeds
    And the cache holds "alpha" 1.0
    And nothing suggests a [sources] line

  Scenario: a folder the manifest already names as a path source suggests nothing
    Given the project folder "deps" holds "alpha" 1.0
    And lvpm.toml has the path source "vendored" for "deps"
    When I run "lvpm cache add deps"
    Then the command succeeds
    And nothing suggests a [sources] line
