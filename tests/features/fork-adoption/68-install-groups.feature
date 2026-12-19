Feature: pick groups at install with --with, --without, --only and include-groups
  labview-package-manager/lvpm#68. lvpm 0.3 documents --with, --without and
  --only, and lets a group take in another with include-groups. --with is
  --group without a package; --without applies after includes, and
  --only installs the named groups and what they include, and not
  [dependencies] unless selected by the default selection.

  Background:
    Given fixture packages "alpha" 1.0, "beta" 1.0, "caraya" 1.0 requiring "delta" >= 1.0, "delta" 1.0, "ci_tools" 1.0 and 2.0 requiring "alpha" >= 1.0
    And a project with labview "2024" depending on "alpha" "*", with a scratch destination "dest"

  Scenario Outline: the group flags decide what is installed
    Given lvpm.toml has [dependencies.dev] "caraya" "*"; [dependencies.test] "beta" "*"; [dependencies.ci] include-groups = ["test"], "ci_tools" "*"
    When I run "lvpm install <flags> --prefix dest"
    Then the command succeeds and dest's lvpm-installed packages are exactly <installed>

    Examples:
      | flags                    | installed                           |
      | --with test                | alpha, beta                       |
      | --with ci                  | alpha, beta, ci_tools             |
      | --with ci --without test   | alpha, ci_tools                   |
      | --with ci --without dev  | alpha, beta, ci_tools               |
      | --only test              | beta                                |
      | --only ci                | alpha, beta, ci_tools               |
      | --only test,dev          | beta, caraya, delta                 |

  Scenario: a group includes another with include-groups
    Given lvpm.toml has [dependencies.test] "beta" "*"; [dependencies.ci] include-groups = ["test"], "ci_tools" "*"
    When I run "lvpm install --with ci --prefix dest"
    Then the command succeeds and dest's lvpm-installed packages are exactly alpha, beta, ci_tools

  Scenario: the groups left out are named
    Given lvpm.toml has [dependencies.test] "beta" "*"; [dependencies.ci] "ci_tools" "*"
    When I run "lvpm install --prefix dest"
    Then the command succeeds and dest's lvpm-installed packages are exactly alpha
    And the output says "groups not selected: test, ci (--with <GROUP> adds one)"

  Scenario: install with a package and --group brings the group's include-groups
    Given lvpm.toml has [dependencies.dev] "caraya" "*"; [dependencies.test] "beta" "*"; [dependencies.ci] include-groups = ["test"]
    When I run "lvpm install ci_tools --group ci --prefix dest"
    Then the command succeeds and dest's lvpm-installed packages are exactly alpha, beta, ci_tools

  Scenario: --only names no group as left out
    Given lvpm.toml has [dependencies.test] "beta" "*"; [dependencies.ci] "ci_tools" "*"
    When I run "lvpm install --only test --prefix dest"
    Then the command succeeds and dest's lvpm-installed packages are exactly beta
    And the output does not say "groups not selected"

  Scenario: a group may be excluded after it is included
    Given lvpm.toml has [dependencies.dev] "caraya" "*"; [dependencies.ci] include-groups = ["dev"], "ci_tools" "*"
    When I run "lvpm install --with ci --without dev --prefix dest"
    Then the command succeeds and dest's lvpm-installed packages are exactly alpha, ci_tools

  Scenario Outline: an excluded group is left out even when selected
    Given lvpm.toml has [dependencies.dev] "caraya" "*"
    When I run "lvpm install <flags> --prefix dest"
    Then the command succeeds and dest's lvpm-installed packages are exactly alpha

    Examples:
      | flags                     |
      | --with dev --without dev  |
      | --group dev --without dev |

  Scenario Outline: a wrong include-groups is refused when read
    Given lvpm.toml has <manifest>
    When I run "lvpm lock"
    Then the command fails naming <named>
    And lvpm.lock does not exist

    Examples:
      | manifest                                                                                | named                                       |
      | [dependencies.ci] include-groups = ["test"]                                         | "[dependencies.ci]" and "test"         |
      | [dependencies.ci] include-groups = "test"; [dependencies.test] "beta" "*"     | "[dependencies.ci]" and "include-groups" |
      | [dependencies.a] include-groups = ["b"]; [dependencies.b] include-groups = ["a"] | "include-groups" and "a -> b -> a"          |
