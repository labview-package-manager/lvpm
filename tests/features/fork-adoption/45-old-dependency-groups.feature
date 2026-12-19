Feature: Named dependency groups use the dependencies namespace
  Every group uses [dependencies.<name>]. Legacy [dependency-groups] syntax is
  refused, and a group cannot be replaced by a dependency with the same name.

  Background:
    Given fixture packages "alpha" 1.0, "beta" 1.0, "caraya" 1.0 requiring "delta" >= 1.0, "delta" 1.0, "ci_tools" 1.0 and 2.0 requiring "alpha" >= 1.0
    And a project with labview "2024" depending on "alpha" "*", with a scratch destination "dest"

  Scenario: a named group installs when selected
    Given lvpm.toml has [dependencies.test] "ci_tools" "*"
    When I run "lvpm sync --group test --prefix dest"
    Then the command succeeds and dest's lvpm-installed packages are exactly alpha, ci_tools

  Scenario: the legacy group table is rejected with a migration path
    Given lvpm.toml has [dependency-groups] test = "ci_tools"
    When I run "lvpm sync --prefix dest"
    Then the command fails with: [dependency-groups] is a legacy group spelling; move its entries to [dependencies.test]

  Scenario: a package cannot replace a group with the same name
    Given lvpm.toml has [dependencies.test] "ci_tools" "*"
    When I run "lvpm install test --prefix dest"
    Then the command fails naming "conflicts with group"
    And lvpm.toml is byte-identical to before

  Scenario: group names are case-sensitive
    Given lvpm.toml has [dependencies.test] "ci_tools" "*"
    When I run "lvpm sync --group Test --prefix dest"
    Then the command fails saying "unknown group 'Test'; defined groups: test"
    And lvpm.toml and lvpm.lock are byte-identical to before
