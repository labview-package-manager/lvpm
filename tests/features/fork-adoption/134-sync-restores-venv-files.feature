Feature: sync restores a venv package whose recorded files are gone (labview-package-manager/lvpm#134)
  "lvpm launch" refuses a venv with a recorded file gone and says to run
  "lvpm sync". Sync has to put the files back, or the user is sent in a loop.
  The venv is on a stand-in LabVIEW, so these run on every cargo test. The
  stand-in cannot start, so "launch" is judged by whether it still refuses.

  Background:
    Given a venv on a stand-in LabVIEW, for a project that reads only the local packages
    And these local packages, each placing fixture.txt in its own vi.lib folder:
      | name  | requires |
      | beta  |          |
    And a local package "alpha" placing two files, a.txt and b.txt, in its own vi.lib folder
    And lvpm.toml declares "alpha" in [dependencies]
    And lvpm.toml declares "beta" in [dependencies]
    And "lvpm sync" has succeeded

  Scenario: launch refuses a venv with a file gone, and sync repairs it
    Given one of alpha's files in the venv is deleted
    When I run "lvpm launch"
    Then the output says "files missing"
    When I run "lvpm sync"
    Then the exit code is 0
    And all of alpha's files exist in the venv
    When I run "lvpm launch"
    Then the output has no line matching "files missing"

  Scenario: a file gone from one package leaves the other alone
    Given one of alpha's files in the venv is deleted
    When I run "lvpm sync"
    Then the exit code is 0
    And the output says "replace alpha"
    And the output has no line matching "replace beta"
    And all of beta's files exist in the venv

  Scenario: every file of a package gone
    Given all of alpha's files in the venv are deleted
    When I run "lvpm sync"
    Then the exit code is 0
    And all of alpha's files exist in the venv
    When I run "lvpm launch"
    Then the output has no line matching "files missing"

  Scenario: a second sync after the repair has nothing to do
    Given one of alpha's files in the venv is deleted
    And "lvpm sync" has succeeded
    When I run "lvpm sync"
    Then the exit code is 0
    And the output says "nothing to do"

  Scenario: a package whose PostInstall hook was skipped is restored and the hook stays pending
    Given a local package "hooked" that declares a PostInstall hook and requires ""
    And lvpm.toml declares "hooked" in [dependencies]
    And "lvpm sync" has succeeded
    Then the install record of "hooked" says post_install "pending"
    Given one of hooked's files in the venv is deleted
    When I run "lvpm sync"
    Then the exit code is 0
    And all of hooked's files exist in the venv
    And the install record of "hooked" says post_install "pending"
