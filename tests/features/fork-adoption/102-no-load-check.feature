@labview
Feature: a venv install starts no LabVIEW after linkfix (#102)

  The load check opened every VI linkfix made source-only in the venv's
  LabVIEW, for issue #77, which is not proven. An install needs no LabVIEW:
  downloads, checks, file copies and linkfix. `--resave`, `--relink` and
  hooks still start one when asked for.

  Scenario: installing into a venv runs linkfix and starts no LabVIEW
    Given a venv for LabVIEW 2026 and the VI fixture package
    And LV_RTE_HEADLESS is set
    When I run "lvpm install lvpm_vi_fixture --no-relink --no-project --labview-version 2026"
    Then the exit code is 0
    And the command's output matches "linkfix: preparing installed files"
    And the command's output does not match "load check"
    And the command's output does not match "starting LabVIEW"
