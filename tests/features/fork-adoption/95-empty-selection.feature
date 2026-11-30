Feature: an empty selection does not empty a destination unasked
  labview-package-manager/lvpm#95.

  Background:
    Given fixture packages "alpha" 1.0, "alpha" 2.0, "extra" 1.0 and "zeta" 1.0
    And a project whose lvpm.toml says labview = ">=2026"

  Scenario Outline: with no terminal, a sync that would remove everything fails
    Given dest has "alpha" 1.0 and "extra" 1.0 installed
    When I run "<command>" with no terminal
    Then the command fails naming "would remove all 2 installed packages"
    And the command fails naming "<why>"
    And the command fails naming "next: <command> --yes"
    And dest's lvpm-installed packages are exactly "alpha" 1.0 and "extra" 1.0
    And no lvpm.lock exists

    Examples:
      | command                         | why                               |
      | lvpm sync --prefix dest         | no terminal to ask in             |
      | lvpm install --prefix dest      | no terminal to ask in             |
      | lvpm sync --prefix dest --json  | --json gives no terminal to ask in |

  Scenario Outline: --yes and LVPM_YES empty it
    Given dest has "alpha" 1.0 and "extra" 1.0 installed
    And LVPM_YES is set to "<env>"
    When I run "<command>" with no terminal
    Then the command succeeds
    And dest has no lvpm-installed packages

    Examples:
      | command                        | env |
      | lvpm sync --prefix dest --yes  |     |
      | lvpm sync --prefix dest        | 1   |

  Scenario: in a terminal, the question is the yes
    Given dest has "alpha" 1.0 and "extra" 1.0 installed
    When I run "lvpm sync --prefix dest" in a terminal and answer "y"
    Then it asked "remove 2 packages (alpha 1.0, extra 1.0)? [y/N]"
    And the command succeeds
    And dest has no lvpm-installed packages

  Scenario: a sync that keeps a package goes ahead with no terminal
    Given the project depends on "alpha" ">=1.0"
    And dest has "alpha" 1.0 and "extra" 1.0 installed
    When I run "lvpm sync --prefix dest" with no terminal
    Then dest's lvpm-installed packages are exactly "alpha" 2.0

  Scenario: a project with no dependencies and nothing installed syncs
    Given an empty dest
    When I run "lvpm sync --prefix dest" with no terminal
    Then the command succeeds
    And dest has no lvpm-installed packages
