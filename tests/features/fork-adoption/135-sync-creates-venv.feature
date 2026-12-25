Feature: sync creates the venv for a project that has none (#135)
  A project with an lvpm.toml and no venv gets one from "lvpm sync", as "uv
  sync" makes .venv: one command takes a hand-written manifest to a ready
  venv. "lvpm venv create" stays for creating one with options. The venv is on a stand-in LabVIEW, so these run
  on every cargo test.

  Background:
    Given a stand-in LabVIEW 2099

  Scenario: a hand-written manifest becomes a ready venv with one command
    Given a project for LabVIEW 2099 that reads only the local packages
    And these local packages, each placing fixture.txt in its own vi.lib folder:
      | name  | requires |
      | alpha |          |
    And lvpm.toml declares "alpha" in [dependencies]
    When I run "lvpm sync"
    Then the exit code is 0
    And a venv exists in the project
    And the venv holds "alpha/vi.lib/alpha/fixture.txt"
    And lvpm.lock exists
    And stderr says "created venv"

  Scenario: list does not create a venv
    Given a project for LabVIEW 2099 that reads only the local packages
    When I run "lvpm list"
    Then the exit code is 1
    And no venv exists in the project
    And stderr says "has a lvpm.toml but no venv"
    And stderr says "lvpm sync"

  Scenario: a second sync does not announce a new venv
    Given a project for LabVIEW 2099 that reads only the local packages
    And "lvpm sync" has succeeded
    When I run "lvpm sync"
    Then the exit code is 0
    And stderr does not say "created venv"

  Scenario: a failed venv creation leaves nothing behind
    Given a project for LabVIEW 2100 that reads only the local packages
    When I run "lvpm sync"
    Then the exit code is 1
    And stderr says "2100"
    And no venv exists in the project

  Scenario: a project keeps its venv after its containing folder is renamed
    Given a project for LabVIEW 2099 that reads only the local packages
    And these local packages, each placing fixture.txt in its own vi.lib folder:
      | name  | requires |
      | alpha |          |
    And lvpm.toml declares "alpha" in [dependencies]
    And "lvpm sync" has succeeded
    When the project folder is renamed
    And I run "lvpm sync"
    Then the exit code is 0
    And the venv holds "alpha/vi.lib/alpha/fixture.txt"
