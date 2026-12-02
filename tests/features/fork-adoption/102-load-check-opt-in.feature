@labview
Feature: the load check runs only when asked for (#102)

  The load check opens every VI linkfix made source-only in the venv's
  LabVIEW, for issue #77, which is not proven. On a large project that is
  thousands of VIs per install, so a venv install starts no LabVIEW after
  linkfix unless `--load-check` asks for it. `--resave`, `--relink` and hooks
  still start one when asked for.

  Scenario: installing into a venv runs linkfix and starts no LabVIEW
    Given a venv for LabVIEW 2026 and the VI fixture package
    And LV_RTE_HEADLESS is set
    When I run "lvpm install lvpm_vi_fixture --no-relink --no-project --labview-version 2026"
    Then the exit code is 0
    And the command's output matches "linkfix: preparing installed files"
    And the command's output does not match "load check"
    And the command's output does not match "starting LabVIEW"

  # The fixture's VI is already source-only, so linkfix separates nothing and
  # the check has nothing to open. The check itself is covered by the unit
  # tests in ops/load_check.rs.
  Scenario: --load-check with no VI linkfix made source-only starts no LabVIEW
    Given a venv for LabVIEW 2026 and the VI fixture package
    And LV_RTE_HEADLESS is set
    When I run "lvpm install lvpm_vi_fixture --no-relink --no-project --labview-version 2026 --load-check"
    Then the exit code is 0
    And the command's output matches "compiled code separated 0"
    And the command's output does not match "load check"
    And the command's output does not match "starting LabVIEW"
