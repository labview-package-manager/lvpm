Feature: Dependency groups
  A project names every dependency group, including dev, as
  [dependencies.<name>]. Every command that reads the manifest refuses a
  malformed group and names the header and the rule.

  Background:
    Given fixture packages "alpha" 1.0, "beta" 1.0, "caraya" 1.0 requiring "delta" >= 1.0, "delta" 1.0, "ci_tools" 1.0 and 2.0 requiring "alpha" >= 1.0
    And a project with labview "2024" depending on "alpha" "*", with a scratch destination "dest"

  # AC4
  Scenario Outline: malformed or legacy group syntax is refused when read
    Given lvpm.toml has <manifest>
    When I run "lvpm lock"
    Then the command fails naming <named>
    And lvpm.lock does not exist

    Examples:
      | manifest                                       | named                                                    |
      | [dependency-groups] ci = "ci_tools"            | "[dependency-groups]" and "[dependencies.ci]"           |
      | [dev-dependencies] "caraya" "*"                | "legacy dev-dependency" and "[dependencies.dev]"        |
      | [dependencies."a.b"] "beta" "*"                | "a.b" and "letters, digits, - and _"                     |
      | [dependencies.ci] "ci_tools" "~1.0"            | "[dependencies.ci] ci_tools"                             |

  # AC7
  Scenario: the lock marks what only groups need
    Given lvpm.toml has [dependencies.dev] "caraya" "*"; [dependencies.ci] "ci_tools" "*", "caraya" "*"
    When I run "lvpm lock"
    Then lvpm.lock is format 4 and has no "dev =" line
    And lvpm.lock gives "caraya" and "delta" groups ["ci", "dev"], "ci_tools" groups ["ci"], and "alpha" no groups

  # AC3
  Scenario Outline: a group change makes the lock stale
    Given lvpm.toml has [dependencies.ci] "ci_tools" "*" and a current lvpm.lock
    And lvpm.toml <change>
    When I run "lvpm lock --check"
    Then the command fails saying lvpm.lock is out of date: <reason>

    Examples:
      | change                                           | reason                                                      |
      | now also lists [dependencies.ci] "beta" "*" | [dependencies.ci] dependency "beta" was added          |
      | no longer lists [dependencies.ci] "ci_tools" | [dependencies.ci] dependency "ci_tools" was removed    |
      | has no [dependencies.ci] table              | [dependencies.ci] dependency "ci_tools" was removed    |
      | gives [dependencies.ci] "ci_tools" "1.0"    | [dependencies.ci] "ci_tools" "1.0" excludes locked 2.0 |

  # AC3, AC6
  Scenario: lock --upgrade-package moves a group's pin and rewrites it
    Given lvpm.toml has [dependencies.ci] "ci_tools" "1.0" and lvpm.lock holds "ci_tools" 1.0
    When I run "lvpm lock --upgrade-package ci_tools@2.0"
    Then lvpm.lock gives "ci_tools" 2.0 groups ["ci"]
    And [dependencies.ci] says "ci_tools" = "2.0"

  # AC9
  Scenario: a previous-format lock is stale
    Given an lvpm.lock in format 1 with "caraya" marked dev = true
    When I run "lvpm lock --check"
    Then the command fails saying "lvpm.lock is out of date: the lock format is outdated (this lvpm writes format 4); run `lvpm lock` to update it"

  # AC9
  Scenario: lvpm lock rewrites a format 1 lock as format 4
    Given an lvpm.lock in format 1 with "caraya" marked dev = true
    When I run "lvpm lock"
    Then lvpm.lock is format 4

  # AC9
  Scenario: --locked refuses a format 1 lock without changing anything
    Given an lvpm.lock in format 1 with "caraya" marked dev = true
    When I run "lvpm sync --locked --prefix dest"
    Then the command fails saying the lock format is outdated
    And dest and lvpm.lock are byte-identical to before

  # AC1, AC2
  Scenario Outline: the selection decides what is installed
    Given lvpm.toml has [dependencies.dev] "caraya" "*"; [dependencies.ci] "caraya" "*", "ci_tools" "*", "delta" "*" and a current lvpm.lock
    When I run "lvpm sync <flags> --prefix dest"
    Then dest's lvpm-installed packages are exactly <installed>

    Examples:
      | flags                 | installed                      |
      |                       | alpha                          |
      | --group ci            | alpha, caraya, ci_tools, delta |
      | --group ci --group ci | alpha, caraya, ci_tools, delta |
      | --group dev           | alpha, caraya, delta           |

  # AC1
  Scenario: an unselected group's package is announced, then removed
    Given lvpm.toml has [dependencies.ci] "ci_tools" "*", a current lvpm.lock, and dest synced with "--group ci"
    When I run "lvpm sync --prefix dest"
    Then the line "ci_tools: only the group ci needs it, and it is not selected" comes before the removal output
    And dest's lvpm-installed packages are exactly alpha

  # AC2
  Scenario Outline: a package both [dependencies] and a group need survives every selection
    Given lvpm.toml has [dependencies.ci] "ci_tools" "*", "alpha" "*" and a current lvpm.lock
    When I run "lvpm sync <flags> --prefix dest"
    Then "alpha" is installed in dest

    Examples:
      | flags      |
      |            |
      | --group ci |

  # AC8
  Scenario Outline: an unknown group fails before anything changes
    Given lvpm.toml has [dependencies.ci] "ci_tools" "*", <lock>, and "beta" 1.0 installed in dest
    When I run "lvpm sync --group nope --prefix dest"
    Then the command fails saying "unknown group 'nope'; defined groups: ci"
    And dest, lvpm.lock and lvpm.toml are byte-identical to before

    Examples:
      | lock                |
      | a current lvpm.lock |
      | a stale lvpm.lock   |
      | no lvpm.lock        |

  # AC1
  Scenario: an empty group is a known group
    Given lvpm.toml has [dependencies.ci] empty and a current lvpm.lock
    When I run "lvpm sync --group ci --prefix dest"
    Then the command succeeds and dest's lvpm-installed packages are exactly alpha

  # AC8
  Scenario: dev is unknown unless it is defined like every other group
    Given a current lvpm.lock and no [dependencies.dev]
    When I run "lvpm sync --group dev --prefix dest"
    Then the command fails saying "unknown group 'dev'; defined groups:"

  # AC1
  Scenario: bare install takes --group like sync
    Given lvpm.toml has [dependencies.ci] "ci_tools" "*" and a current lvpm.lock
    When I run "lvpm install --group ci --prefix dest"
    Then dest's lvpm-installed packages are exactly alpha and ci_tools
    And lvpm.lock is byte-identical to before

  Scenario: --group with a package saves it in that group, as install --group does
    When I run "lvpm install beta --group ci --prefix dest"
    Then [dependencies.ci] says "beta" = ">=1.0"
    And lvpm.lock gives "beta" groups ["ci"]
    And "beta" 1.0 is installed

  # AC6, AC7
  Scenario: install --group writes the group's table and installs it
    When I run "lvpm install ci_tools --group ci --prefix dest"
    Then [dependencies.ci] says "ci_tools" = ">=2.0"
    And the output says "created [dependencies.ci], a new group"
    And lvpm.lock gives "ci_tools" groups ["ci"]
    And "ci_tools" 2.0 is installed

  # AC11
  Scenario: install --group reports the group in JSON
    When I run "lvpm install ci_tools --group ci --json --prefix dest"
    Then the manifest-edited event has "group": "ci"

  # AC10
  Scenario: a later install keeps what a group installed
    Given lvpm.toml has [dependencies.ci] "ci_tools" "*", a current lvpm.lock, and dest synced with "--group ci"
    When I run "lvpm install beta --prefix dest"
    Then dest's lvpm-installed packages are exactly alpha, beta, ci_tools

  # AC10
  Scenario: a later uninstall keeps what a group installed
    Given lvpm.toml has [dependencies] "beta" "*"; [dependencies.ci] "ci_tools" "*", a current lvpm.lock, and dest synced with "--group ci"
    When I run "lvpm uninstall beta --prefix dest"
    Then dest's lvpm-installed packages are exactly alpha, ci_tools

  # AC10
  Scenario: install of a package does not install another group
    Given lvpm.toml has [dependencies.ci] "ci_tools" "*" and a current lvpm.lock
    When I run "lvpm install beta --prefix dest"
    Then dest's lvpm-installed packages are exactly alpha, beta

  # AC6
  # AC6
  Scenario: uninstall --group removes from the group
    Given lvpm.toml has [dependencies.ci] "ci_tools" "*", a current lvpm.lock, and dest synced with "--group ci"
    When I run "lvpm uninstall ci_tools --group ci --prefix dest"
    Then "ci_tools" is gone from [dependencies.ci], lvpm.lock and dest

  Scenario: uninstall from the wrong table lists every table holding it
    Given lvpm.toml has [dependencies] "beta" "*"; [dependencies.ci] "beta" "*"; [dependencies.docs] empty
    When I run "lvpm uninstall beta --group docs --prefix dest"
    Then the command fails saying "beta" is in [dependencies] and [dependencies.ci], with one next line each: "lvpm uninstall beta --prefix dest" and "lvpm uninstall beta --group ci --prefix dest"

  Scenario Outline: uninstall --group of something that is not there fails
    Given lvpm.toml has [dependencies.ci] "ci_tools" "*"
    When I run "lvpm uninstall <name> --group <group> --prefix dest"
    Then the command fails naming <named>
    And lvpm.toml and lvpm.lock are byte-identical to before

    Examples:
      | name     | group | named                                           |
      | beta     | ci    | "beta" and "[dependencies.ci]"             |
      | ci_tools | nope  | "unknown group 'nope'; defined groups: ci" |

  Scenario Outline: a bad --group on install is refused before any change
    When I run "lvpm install beta <flags> --prefix dest"
    Then the command fails naming <named>
    And lvpm.toml is byte-identical to before

    Examples:
      | flags            | named                      |
      | --group a.b      | "letters, digits, - and _" |

  Scenario: the docs describe the groups that are built
    Then docs/manifest.md mentions "[dependencies.<name>]"
    And docs/manifest.md mentions "--group"
    And docs/manifest.md mentions "no dev-specific"
    And docs/manifest.md does not mention "not built in this fork"
    And docs/usage.md mentions "lvpm sync --group"
