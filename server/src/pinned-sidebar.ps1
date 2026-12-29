# Read the visible sidebar model without clicking, scrolling or activating the window.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$element = [Windows.Automation.AutomationElement]
$scope = [Windows.Automation.TreeScope]
$control = [Windows.Automation.ControlType]
$handle = (Get-Process -Id $env:REACH_DESKTOP_PID).MainWindowHandle
if ($handle -eq [IntPtr]::Zero) { return }
$window = $element::FromHandle($handle)

function Find-SidebarControl($parent, $type, $name) {
    $condition = [Windows.Automation.AndCondition]::new(
        [Windows.Automation.PropertyCondition]::new($element::ControlTypeProperty, $type),
        [Windows.Automation.PropertyCondition]::new($element::NameProperty, $name))
    $parent.FindFirst($scope::Descendants, $condition)
}

$sidebar = Find-SidebarControl $window $control::Group '聊天历史记录'
if (!$sidebar) { return }
$header = Find-SidebarControl $sidebar $control::Button '置顶'
if (!$header) { return }
$section = $header.GetCurrentPattern([Windows.Automation.ExpandCollapsePattern]::Pattern)
if ($section.Current.ExpandCollapseState -ne 'Expanded') { return }

$walker = [Windows.Automation.TreeWalker]::ControlViewWalker
$group = $walker.GetNextSibling($walker.GetParent($header))
while ($group -and $group.Current.ControlType -eq $control::Button) {
    $group = $walker.GetNextSibling($group)
}
if (!$group -or $group.Current.ControlType -ne $control::Group) { return }

$items = [Windows.Automation.PropertyCondition]::new($element::ControlTypeProperty, $control::ListItem)
$button = [Windows.Automation.PropertyCondition]::new($element::ControlTypeProperty, $control::Button)
$titles = foreach ($row in $group.FindAll($scope::Descendants, $items)) {
    if ($row.Current.Name.StartsWith('置顶聊天')) {
        $row.FindFirst($scope::Children, $button).Current.Name
    }
}
[Console]::Write((ConvertTo-Json -InputObject @($titles) -Compress))
