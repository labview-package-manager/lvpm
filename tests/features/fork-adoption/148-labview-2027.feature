Feature: LabVIEW 2027 keeps its preferences in LabVIEW Data
  labview-package-manager/lvpm#148. From 2027, LabVIEW's user preferences move
  from the installation folder to the user's LabVIEW Data folder. Global
  installs under Program Files also need elevation.

  Scenario: a 2027 venv inherits LabVIEW Data preferences
    Given a LabVIEW 2027 installation with an ini in LabVIEW Data setting custom=True
    When I create and start its venv
    Then the venv labview.ini contains custom=True
    And the venv labview.ini contains lvpm's LVAddons, VI Server, cache and data keys

  Scenario: a 2027 venv starts before LabVIEW has created an ini
    Given a LabVIEW 2027 installation with no ini anywhere
    When I create and start its venv
    Then the venv labview.ini contains lvpm's keys

  Scenario: 2026 preferences remain beside the executable
    Given a LabVIEW 2026 installation with LabVIEW.ini beside its executable
    When I create and start its venv
    Then the venv labview.ini is copied from that executable-directory ini

  @windows
  Scenario: global 2027 install requires elevation
    Given a LabVIEW 2027 installation
    And lvpm is not elevated
    When I run "lvpm install --global"
    Then the command fails before writing a file
    And the error says to run lvpm as administrator
