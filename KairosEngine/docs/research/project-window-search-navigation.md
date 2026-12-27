# Unity / Tuanjie Project Window — Search Selection and Post-Search Navigation

> **Date:** 2026-12-27
> **Scope:** Classic Project window search (legacy / "Classic Search", implemented by `ProjectBrowser`) in Unity 2022.3 LTS, Unity 6 (6000.0 / 6000.3, with a source spot-check of 7000.0.0b2) and Tuanjie Engine 1.x (2022.3-based).
> **Related plan:** `docs/plan/project-panel/content-toolbar.md` §2.1, D18; `docs/plan/project-panel/README.md` D18.
> **Status:** Official documentation + first-party reference source + Unity Issue Tracker complete. **No first-hand Tuanjie UI behavior was captured** (see §1).

Evidence labels used below:

- **[D]** official Unity Manual / Scripting API page
- **[S]** first-party reference source: Unity-Technologies/UnityCsReference at a released tag
- **[I]** Unity Issue Tracker (official tracker; report/repro text is user-written, so treated as **secondary**, not as a specification)
- **[T]** official Tuanjie Manual / official Tuanjie release notes
- **[C]** Unity Discussions (community, **secondary**)

---

## 0. TL;DR

| # | Question | Answer | Basis |
|---|---|---|---|
| 1 | While typing, is the folder tree filtered or are results flat? | Results are a **list/grid of matching assets in the list area**, not a filtered folder tree. In **Two Column Layout** the folder tree stays visible and unchanged; in **One Column Layout** the asset tree is hidden and replaced by the results list. | [S] 2022.3.62f1 L2034-L2061, L227-L325; [D] only says matches "appear in alphabetical order" / are listed "in tabs" |
| 1 | Does clicking a result change the current folder or keep the search? | **Keeps the search active.** It only selects the clicked asset(s) and records that a search result was selected. The folder tree / current folder are not navigated to the result until search ends. | [S] L1220-L1251, L1304-L1321; not stated in the Manual |
| 2 | After selecting a result and clearing/exiting search, what happens? | Search ends. If a result was selected during the search, Unity **frames the active selected item** in its **containing folder**: two-column switches the current folder to that folder, frames it in the folder tree, shows its contents and frames the item in the list; one-column reveals/frames the item in the asset tree. | [S] L2503-L2537, L2912-L2964; [I] UUM-125689, UUM-31369 corroborate |
| 2 | Folder result vs file result? | Both use `GetContainingFolder(assetPath)` — i.e. the **parent**. Clearing after selecting a **folder** result selects/shows that folder in its **parent**, it does **not** enter the folder. In one-column mode the folder itself is framed in the tree. | [S] L2936-L2964; `ProjectWindowUtil.GetContainingFolder` |
| 2 | Ancestors, current folder, scrolling? | Source calls `Frame` on the folder tree / asset tree / list area, and `ShowFolderContents(containingFolder, true)`. Those are the editor's reveal + scroll-to operations (the same `FrameObjectPrivate` path as the documented **F = Frame selected** shortcut). Low-level expand/scroll lives in native tree/list code, not in the C# we can read. | [S] L1895-L1904, L2912-L2964; [D] F wording |
| 3 | Multiple selected search results? | Only **`Selection.activeInstanceID`** is framed. Exit does not rewrite `Selection.instanceIDs`, so the **full selection is retained**; the view goes to the active item's containing folder, so selections in other folders are retained but no longer visible. | [S] L2503-L2537, L2912-L2964, L1296-L1321; not documented, not first-hand verified |
| 4 | Esc / two-stage Esc? | Clearing X, deleting text and Esc all lead to the same empty-search state. Source: Esc in a search field sets the original text to `""`, clears the editor text and calls `EndEditing()`. **No two-stage Esc logic exists in the inspected code.** Manuals do not document Esc for the Project search box; Issue Tracker treats "Esc deletes the search text" as the expected behavior. | [S] EditorGUI.cs L1226-L1251, L1893-L1913; [I] UUM-28057, UUM-43503; Manuals silent |
| 4 | Scope? | Documented: All, top-level folders, current selected folder, Asset Store. Unity 6 Classic Search says "tabs: All, In Packages, In Assets, and the current folder". Source enum: `AllAssets / InAssetsOnly / InPackagesOnly / SelectedFolders`, default **`InAssetsOnly` (In Assets)**; UI labels `All`, `In Packages`, `In Assets`, `Selected folder` (or the selected folder name(s)). **There is no "In Library" scope**; the search list only supports assets under `Assets` and `Packages`. | [D] Classic Search / ProjectView; [S] SearchFilter.cs L17-L23, L53; ProjectBrowser.cs L221-L227; ObjectListArea.cs L282 |
| 5 | Parity implication | The plan's exit-search **Locate** behavior is aligned with Unity's source (parent folder, keep selection, reveal item). The plan's **"In Library" scope / "All includes Library"** and **"two-stage Esc"** are **not** Unity/Tuanjie parity claims. Unity clears the search when a folder is clicked in the folder tree under All / In Assets / In Packages. Tuanjie interaction details remain unverified. | §7 |

---

## 1. Evidence base and version map

### 1.1 What was inspected

- **Official Unity Manual pages** for 2022.3 LTS and 6000.0 / 6000.3 LTS (the 2022.3 pages currently show the "This version of Unity is unsupported" banner, but the text is available).
- **UnityCsReference** (Unity's published C# reference source), cloned at tags **`2022.3.62f1`**, **`6000.0.87f1`**, **`6000.3.9f1`** and **`7000.0.0b2`** (master at the time was Unity 7000.0.0b2, 2026-12-17). Files read: `ProjectBrowser.cs`, `ObjectListArea.cs`, `SearchFilter.cs`, `ProjectWindowUtil.cs`, `EditorGUI.cs`.
  - UnityCsReference is only the **C# layer**. `TreeView.Frame`, `ObjectListArea` internals / `ShowObjectsInList`, the search engine session, and the search field control's native parts are not in that repository. Statements about "expand ancestors / scroll into view" therefore rest on the Manual's F definition ("show the selected asset in its containing folder") plus the C# `Frame` calls, not on a line-by-line implementation of scrolling.
- **Unity Issue Tracker** items (secondary evidence: repro steps and expected/actual results are reporter-written; used only where the Manual is silent and clearly labeled).
- **Tuanjie official Manual** (current 1.11, plus archived 1.10 and 1.8 pages) and official release notes.

### 1.2 Tuanjie first-hand probe — not completed

- Tuanjie **1.8.4** (editor version `2022.3.62t6`) is installed on this host at `D:\UnityInstalls\2022.3.62t6\Editor\Tuanjie.exe`. A clean scratch project was created, its generated `ProjectVersion.txt` read `m_EditorVersion: 2022.3.62t6` / `m_TuanjieEditorVersion: 1.8.4`, and the editor was launched on it.
- **The editor UI could not be driven:** computer-use approval returned `APP_APPROVAL_UNAVAILABLE` for the delegated session, and the lead reported `APP_ACCESS_TIMED_OUT`. No clicks/typing/screenshots were taken. The scratch project, logs and temporary source checkouts were then removed.
- Consequently **every Tuanjie statement below that goes beyond the exact Manual text is inference from the shared Unity 2022.3 base**, not observed Tuanjie behavior. The same applies to any claim about Tuanjie 1.11 specifically.
- Tuanjie 1.11.0/1.11.4, 1.10.0 and 1.8.4 release notes all state `当前版本Base：Unity 2022.3.62f1` [T5-T8]. That makes the Unity 2022.3 reference source a reasonable baseline, but it is not proof that Tuanjie's editor code or UI is identical.

### 1.3 Version map for the documented questions

| Product | Manual wording that matters | First-party source checked |
|---|---|---|
| Unity 2022.3 LTS | "A search term acts as a filter for the assets in the Project window. Assets that match the search term appear in alphabetical order. Assets that do not match the search term do not appear in the results." Clearing: "empty the search bar or select the small x icon". ProjectView: scope = All / top-level folders / currently selected folder / Asset Store; F = "show the selected asset in its containing folder"; arrow keys expand/collapse "tree views and search results". | `2022.3.62f1` |
| Unity 6 (6000.0 LTS, 6000.3 LTS) | "Use Classic Search": "The Project window lists matching assets in tabs: All, In Packages, In Assets, and the current folder." "To clear the filter, delete the text or select x in the search box." ProjectView search-scope and F shortcut text is unchanged from 2022.3. | `6000.0.87f1`, `6000.3.9f1` — clear→frame logic identical |
| Unity 7000.0 Beta (not part of the ask; spot-check only) | Manual not reviewed | `7000.0.0b2` — same clear→frame path; one guard tightened (see §6) |
| Tuanjie 1.11 (current Manual) | 中文 Searching: "搜索词充当 Project 窗口中资源的筛选器。与搜索词匹配的资源按字母顺序显示。与搜索词不匹配的资源不会出现在结果中。" Clearing: "要清除搜索并使 GameObject 或资源列表视图恢复正常，请清空搜索栏，或单击搜索栏中的小 x 图标。" ProjectView: scope = "整个项目 (All)、项目的顶级文件夹（单独列出）、当前选择的文件夹或 Asset Store"; F = "定格所选项（即，在包含文件夹中显示所选资源）". | Tuanjie editor source not public; 2022.3 base; **no first-hand UI probe** |
| Tuanjie 1.10 / 1.8 (archived Manuals) | Same 2022.3-style wording; 1.10 ProjectView adds a section on searching the Asset Store from the Project Browser. | Same caveat |

> **Scope caveat:** These findings are for **Classic Search** in the Project window (`ProjectBrowser`). They do not cover the separate Unity Search window opened via **Open in Search**, nor a Project window switched to the **Advanced** search engine in Preferences → Search. A Unity Discussions reply notes that the Advanced engine has its own scope UI and, historically, did not show the All / In Packages / In Assets / Folder choices [C2]. The inspected source is the classic ProjectBrowser path.

---

## 2. Q1 — Typing in the search box; clicking a result

### 2.1 Manual text

- Unity 2022.3 [D1]:
  - "A search term acts as a filter for the assets in the Project window. Assets that match the search term appear in alphabetical order. Assets that do not match the search term do not appear in the results."
  - "To clear your search and return your GameObject or Asset list view to normal, empty the search bar or select the small x icon in the search bar."
- Unity 6 Classic Search [D2] / [D7]:
  - "The Project window lists matching assets in tabs: All, In Packages, In Assets, and the current folder."
  - "To clear the filter, delete the text or select x in the search box."
- Unity Project window reference [D3] / [D4] / [D6]:
  - Search bar: "You can choose to search within the entire Project (All), in the top level folders of your Project (listed individually), in the folder you currently have selected, or within the Asset Store."
  - Shortcut table: "F | Frame selected (ie, show the selected asset in its containing folder)"; "Right arrow | Expand selected item (tree views and search results). If the item is already expanded, this will select its first child item."
- Tuanjie 1.11 [T1] / [T2]:
  - "搜索词充当 Project 窗口中资源的筛选器。与搜索词匹配的资源按字母顺序显示。与搜索词不匹配的资源不会出现在结果中。"
  - "使用搜索栏可在项目中搜索文件。您可以选择在整个项目 (All)、项目的顶级文件夹（单独列出）、当前选择的文件夹或 Asset Store 中进行搜索。"
  - "F | 定格所选项（即，在包含文件夹中显示所选资源）"

**What the docs do and do not say:** none of these pages says the folder tree is filtered, and none uses the word "flat" / "平铺". The only structural wording is "appear in alphabetical order", "lists matching assets in tabs" (Unity 6), and the shortcut table's "tree views and search results" (which hints that some search results can be expandable, but is not elaborated). The folder-tree-vs-list behavior below is therefore **source-derived**, not a manual quote.

### 2.2 Source: what is actually drawn

In UnityCsReference `2022.3.62f1` `ProjectBrowser.cs`:

- **Two Column Layout** — when searching, `SearchAreaBar()` is drawn instead of the breadcrumb; the folder tree and the list area are **both still drawn**:
  - `m_FolderTree.OnGUI(m_TreeViewRect, ...);`
  - `m_ListArea.OnGUI(m_ListAreaRect, ...);`
  - (`Editor/Mono/ProjectBrowser.cs` L2050-L2061)
- **One Column Layout** — when searching, only the **list area** is drawn; the asset tree is not shown:
  - `if (m_SearchFilter.IsSearching()) { SearchAreaBar(); ... m_ListArea.OnGUI(...); } else { ... m_AssetTree.OnGUI(...); }`
  - Comment in source: "AssetTree is not shown so we can steal keyboard control".
  - (L2034-L2048). `OnSelectionChange` repeats: "If searching we are not showing the asset tree but we set selection anyways to ensure its setup when clearing search" (L1297-L1303).
- **Result construction** — `ObjectListArea.InitForSearch` starts a search session and calls `InitListAreaWithItems`; asset paths are deduplicated into `uniqueInstanceIds` and handed to **`ShowObjectsInList(uniqueInstanceIds.ToArray(), rootPaths.ToArray())`** (`Editor/Mono/ObjectListArea.cs` L227-L325; Unity 6 `6000.0.87f1` `ObjectListArea.cs` L222-L318 has the same call at L318). That is a list of matching objects, not a directory hierarchy.
  - Comment at L282: `// We only support assets under "Assets" and "Packages"`.
- **Search scope** — `SearchFilter.cs` defines `enum SearchArea { AllAssets, InAssetsOnly, InPackagesOnly, SelectedFolders }` and defaults `m_SearchArea = SearchArea.InAssetsOnly` (L17-L23, L53). `ProjectBrowser.cs` labels are `All`, `In Packages`, `In Assets`, and for the last scope `Selected folder` or the selected folder name(s) (L221-L227, L618-L699). Unity 6.0.87f1 still has the same labels and default (`6000.0.87f1/ProjectBrowser.cs` L151, L222-L226, L698).

**Conclusion for "flat vs filtered":**

- The **folder tree is not filtered** in Two Column Layout; it remains the normal folder tree.
- The **result set is flat** in the list area: a deduplicated object list shown via `ShowObjectsInList`, in the layout's normal grid/list presentation. In One Column Layout the asset tree is replaced by that list for the duration of the search.
- This matches the plan's "results in Content, left tree stays intact", but the documentation wording is weaker than the source wording. For Tuanjie, the Manual is silent on the layout; treat "same as 2022.3" as inferred.

### 2.3 Source: what clicking a result does

`ProjectBrowser.ListAreaItemSelectedCallback` (`2022.3.62f1` L1220-L1251):

- writes the list area's selection into `Selection.instanceIDs`;
- sets `m_SearchFilter.searchArea = m_LastLocalAssetsSearchArea` ("local asset was selected");
- sets `m_InternalSelectionChange = true` and calls `RefreshSelectedPath()`;
- sets **`m_DidSelectSearchResult = m_SearchFilter.IsSearching();`** (L1247);
- only calls `OpenListAreaSelection()` when `doubleClicked`;
- **does not call `ClearSearch()`**.

`OnSelectionChange` (L1284-L1329) has the matching comment:

> "If searching we keep the search when framing. If folder browsing we change folder and frame current selection in its folder"

and calls `m_ListArea.Frame(instanceID, true, false)` while searching (L1311-L1316). The asset is framed **inside the results list**, not in its containing folder.

So, from the first-party source: **clicking a result keeps the search active and does not change the current folder or navigate the folder tree.** The click is remembered via `m_DidSelectSearchResult`; the actual "locate" happens when the search ends (§3). The Manual does not state this.

### 2.4 Source: clicking in the folder tree while a search is active

`FolderTreeSelectionChanged(folderWasSelected)` (L2586-L2604):

```
if (folderWasSelected) {
    SearchViewState state = GetSearchViewState();
    if (state == SearchViewState.AllAssets || state == SearchViewState.InAssetsOnly ||
        state == SearchViewState.InPackagesOnly) {
        // Clear all except folders if folder is set
        string[] folders = m_SearchFilter.folders;
        ClearSearch();
        m_SearchFilter.folders = folders;
        ...
    }
    m_LastFolders = m_SearchFilter.folders;
}
```

So in the normal scopes (**All / In Assets / In Packages**) selecting a folder in the folder tree **clears the active search** and navigates to that folder. Only the `SelectedFolders` scope keeps searching against the newly selected folder. `6000.3.9f1` `ProjectBrowser.cs` L2619-L2644 has the same logic. This is relevant to the plan's "clicking a tree row during search still updates active" statement (§7).

---

## 3. Q2 — Ending search after selecting a result

### 3.1 How the search ends (X, deleting text, Esc)

**Documented clear paths:**

- Unity 2022.3 [D1]: "empty the search bar or select the small x icon in the search bar."
- Unity 6 [D2]: "delete the text or select x in the search box."
- Tuanjie 1.11 [T1]: "清空搜索栏，或单击搜索栏中的小 x 图标。"

**Esc:** not mentioned in any of the Project window / Searching manual text reviewed, in Unity 2022.3, Unity 6 or Tuanjie 1.8/1.10/1.11. The shortcut tables list Ctrl/Cmd+F for focusing search, F for framing, Ctrl/Cmd+A for select-all-visible, but no Esc.

**Source:** in `EditorGUI.cs` (`2022.3.62f1`), `DoTextField`'s `KeyDown` branch handles `KeyCode.Escape` while the field is editing (L1226-L1251):

- for toolbar search styles it sets `s_OriginalText = ""`;
- `editor.text = s_OriginalText;`
- `editor.EndEditing();`
- `mayHaveChanged = true;`

The Project window's search field is `EditorStyles.toolbarSearchFieldWithJump` (ProjectBrowser.cs L2449), a text style whose name contains "SearchText", so the search branch applies. Thus **Esc clears the search text and ends text editing** in the control. There is no "first Esc clears, second Esc releases focus / clears selection" state machine in the inspected `ProjectBrowser` / `EditorGUI` code.

**X button:** `EditorGUI.ToolbarSearchField` (L1893-L1913) checks mouse-up inside the cancel-button rectangle and sets `text = ""` and `GUI.changed = true`; the field's text then differs and search updates.

All paths converge: empty search text → `UpdateSearchDelayed()` → `SearchFieldStringToFilter(...)` → `TopBarSearchSettingsChanged()` (ProjectBrowser.cs L2495-L2537).

**Secondary Issue Tracker evidence (clearly not primary fact):**

- **UUM-28057** "Escape key is not deleting the text in the Search bar in the Project window": repro ends "Press the Escape key / Observe the Search bar"; **Expected result: The text is deleted**; Actual: not deleted. Found in 2021.3.18f1, 2022.3.33f1, 6000.0.5f1; status **Not Reproducible**, resolution note: "Cannot reproduce in 6000.0.06f1 and 2022.3.36f1." [I3]
- **UUM-43503** "Different results in Search Field in Console and Project window when pressing the ESC key": expected `3.2. Text is deleted`; note: "inserting text and pressing the ESC key deletes text in Search Field in Project, Console, and Hierarchy windows as expected". Fixed [I4].

These establish that "Esc clears the search text" is the intended behavior in Unity's tracker, but they do **not** establish a second Esc stage, nor do they mention clearing the selection.

### 3.2 The exit path: end search → frame the active selection

`ProjectBrowser.TopBarSearchSettingsChanged` (`2022.3.62f1` L2503-L2537):

```csharp
if (!m_SearchFilter.IsSearching())
{
    if (m_DidSelectSearchResult)
    {
        m_DidSelectSearchResult = false;
        FrameObjectPrivate(Selection.activeInstanceID, true, false);
        ...
    }
    else if (m_ViewMode == ViewMode.TwoColumns)
    {
        // Revert to last selected folders
        if (GUIUtility.keyboardControl == 0 || !keyboardValidation || SelectionIsFavorite())
            RevertToLastSelectedFolder(false);
    }
}
```

`FrameObjectPrivate` (L2912-L2934) then:

1. `ClearSearch();`
2. Two Column → `FrameObjectInTwoColumnMode(instanceID, true, false);`
3. One Column → `m_AssetTree.Frame(instanceID, frame, ping);` — comment: "Clear search to switch back to tree view".

`FrameObjectInTwoColumnMode` (L2936-L2964):

```csharp
string containingFolder = ProjectWindowUtil.GetContainingFolder(assetPath);
...
m_FolderTree.Frame(folderInstanceID, frame, ping);
if (frame)
    ShowFolderContents(folderInstanceID, true);
m_ListArea.Frame(instanceID, frame, ping);
```

`ProjectWindowUtil.GetContainingFolder` is purely the substring before the last `/` (`Editor/Mono/ProjectWindow/ProjectWindowUtil.cs`), so for **both files and folders** it returns the **parent folder**. (For `Assets/needle_pack` it returns `Assets`.)

**Consequences (source-derived; the Manual is silent on all of this):**

| Aspect | Two Column Layout | One Column Layout |
|---|---|---|
| What is framed | `Selection.activeInstanceID` — the active clicked result | same |
| Current folder | switches to the item's **containing folder** (`ShowFolderContents(containingFolder, true)`) | there is no separate content pane; the tree is shown again |
| Folder tree | told to `Frame` the containing folder; the active item's folder path is revealed | the item itself is `Frame`d in the asset tree (`m_AssetTree.Frame(instanceID, ...)`) |
| Content pane | shows the containing folder's contents; `m_ListArea.Frame(instanceID, ...)` scrolls/frames the active item | n/a |
| File result | containing folder = its parent; file is visible/selected inside it | file is framed in the tree |
| Folder result | containing folder = **its parent**; the folder itself is the framed/selected item in the parent's content list — **clearing does not enter the folder** | folder is framed in the tree |
| Ancestors / scrolling | `Frame` is the editor's reveal-and-scroll operation; the same `FrameObjectPrivate` path is used by F. C# source does not implement the expansion/scroll itself | same |
| If no result was selected during search | `m_DidSelectSearchResult` is false → reverts to the last selected folder in two-column mode | no frame; returns to the tree |

**What "Frame" means:** the Manual defines the F shortcut as "Frame selected (ie, show the selected asset in its containing folder)" [D3][D4][D6]. The `EventCommandNames.FrameSelected` handler in `ProjectBrowser.cs` calls the same `FrameObjectPrivate(Selection.activeInstanceID, true, false)` (L1895-L1904), and `FrameObjectPrivate` begins with `ClearSearch()` (L2923 in the same file). So **F is a source-confirmed, manual-documented way to exit search and reveal the active selection in its containing folder**. The C# layer's calls to `m_FolderTree.Frame(...)`, `ShowFolderContents(...)`, `m_AssetTree.Frame(...)`, `m_ListArea.Frame(...)` are the reveal calls; how many ancestors are expanded and the exact scrolling mechanics are native implementation details not present in UnityCsReference.

**Important limit:** only results selected **during** the search set `m_DidSelectSearchResult`. If the user had a selection from before, typed a search, selected nothing and cleared it, the view reverts to the previously selected folder instead of framing the old selection.

### 3.3 Independent corroboration (secondary)

- **UUM-125689** (Active / Under Consideration; found in 6000.0.61f1, 6000.1.16f1, 6000.2.10f1, 6000.3.0b8, 6000.4.0a2, 6000.5.0a1) [I1]:
  > "Make a search in Project tab (switch to All). Click on what you were searching for. Click on (x) in the search bar to cancel search. Project will move you to a folder, containing the searched file."
  The bug is about the search scope resetting to "In Assets" later; the repro confirms the containing-folder move in Unity 6.
- **UUM-31369** "Filtering is not disabled when expanding search results using 'Frame Selected' or its shortcut 'F' in the Project window" [I2]:
  > "In the Project search type 'material' / Select one of the found Materials / Press the 'F' key / Observe the found results"
  > "Expected result: all folder items are shown / Actual result: only items containing the 'material' keyword are shown"
  Fixed in 2022.2.15f1 / 2022.2.X, 2023.1.X, 2023.2.X, 2023.2.0a10. This treats F as **expanding/exiting search results to the containing folder**, and shows that before the fix the search filter could remain active.
- **Unity Discussions** [C1] (2016 question, 2018 answer): user asks how to jump to a folder after finding a file; answer: "Just press 'F' button, you will show the selected asset in its containing folder." Old community corroboration only.

---

## 4. Q3 — Multiple selected search results

Primary source (not documented anywhere in the Manuals; not first-hand verified):

- While searching, multi-selection in the result list writes the whole set to `Selection.instanceIDs` and sets `m_DidSelectSearchResult = true` (`ListAreaItemSelectedCallback`, L1220-L1251).
- When the search ends, `TopBarSearchSettingsChanged` passes **only `Selection.activeInstanceID`** to `FrameObjectPrivate` (L2503-L2513). There is no loop over the selection and no code that resets `Selection`.
- `FrameObjectPrivate` / `FrameObjectInTwoColumnMode` only frame one folder and one item (L2912-L2964). Therefore:
  - the **full selection set remains** in `Selection.instanceIDs`;
  - the view switches to the **active item's containing folder only**;
  - other selected items in other folders stay selected but are **not revealed** and are not visible in the current content pane;
  - selected siblings in the same folder are visible and remain highlighted (the list is reinitialized from `Selection.instanceIDs`).
- One Column Layout: `OnSelectionChange` calls `m_AssetTree.SetSelection(Selection.instanceIDs, revealSelectionAndFrameLast)` but only enables reveal/frame when `Selection.instanceIDs.Length <= 1` (L1296-L1303); the exit path then frames the active item via `FrameObjectPrivate`. So other selected rows remain selected in the tree, but only the active one is framed.
- Which item is "active"? The source uses `Selection.activeInstanceID`; its own `OnSelectionChange` computes the framing item as `Selection.instanceIDs[Selection.instanceIDs.Length - 1]` (L1296). Unity's Manual defines the "active" object convention for GameObjects: "By default, Unity considers the last GameObject you select to be the 'active' object." [D5]. For assets the Manual does not spell this out; the last-selected interpretation is a convention plus source inference.
- **Secondary support for selection persistence:** UUM-111110 "Project window selection is not updated when search term is changed" (Won't Fix) [I5]: after selecting all results of `t:prefab` and changing the filter to `t:prefab test2`, deleting removes *all* prefabs, because the original selection is still held even though those assets are no longer visible. This is a bug report, not a specification, but it corroborates that search does not prune `Selection` when visible results change.

**Uncertainties:** the exact active item after Shift-range selection, Ctrl+A, keyboard navigation or Ctrl-click toggling was not observed. The statement "full selection is retained; only the active item's folder is revealed" follows directly from the code path but has no official prose statement or Tuanjie observation.

---

## 5. Q4 — What the official docs say vs. what is silent

| Topic | Unity Manual (2022.3 / 6) | Tuanjie Manual (1.8 / 1.10 / 1.11) | Non-documentation evidence |
|---|---|---|---|
| Search scope | Documented: All / top-level folders / current selected folder / Asset Store [D3][D4][D6]; Unity 6 Classic Search: "tabs: All, In Packages, In Assets, and the current folder" [D2][D7] | Documented: "整个项目 (All)、项目的顶级文件夹（单独列出）、当前选择的文件夹或 Asset Store" [T2]; 1.10 adds an Asset Store search section [T3] | Classic `SearchArea` enum has 4 local areas; default In Assets; labels All / In Packages / In Assets / Selected folder [S] |
| "In Library" scope | **Silent — absent from all pages.** "All" supports `Assets` + `Packages` per source | **Silent — absent** | Source comment: "We only support assets under 'Assets' and 'Packages'" [S] |
| Filter tree vs flat results | **Silent on tree filtering and on "flat".** Says matching assets "appear in alphabetical order" [D1] / are listed "in tabs" [D2] | **Silent** (same font of wording) [T1] | Two-column: folder tree still drawn, results via `ShowObjectsInList`; one-column: asset tree hidden while searching [S] |
| Clearing via X / deleting query text | Documented [D1][D2][D3] | Documented [T1] | Source sets text to ""; then same exit path [S] |
| Esc clears search text | **Silent.** Esc is not in the Project window shortcut table or the Searching page | **Silent** | Source `DoTextField` clears text + `EndEditing()`; tracker UUM-28057/UUM-43503 expects text deleted [I3][I4] |
| Two-stage Esc (clear then release focus / clear selection) | **Silent.** No such wording found in 2022.3, 6000.0, 6000.3 or Tuanjie Manuals | **Silent** | No two-stage logic in inspected `ProjectBrowser` / `EditorGUI`; source ends text editing on the first Esc |
| After clearing, reveal/locate selected result; containing folder becomes current; ancestors expanded; scroll | **Silent.** Manuals only document F as an explicit shortcut; they do not describe what clearing does to selection/folder | **Silent** (F is documented, F behavior on clear is not) | Source `m_DidSelectSearchResult → FrameObjectPrivate(active) → parent folder + show contents + Frame(...)`; F uses same path [S]; trackers [I1][I2] corroborate |
| Folder result vs file result on clear | **Silent** | **Silent** | Source uses `GetContainingFolder(path)` for both → parent [S]; no first-hand verification |
| Multiple results selected on exit | **Silent** | **Silent** | Source frames only `Selection.activeInstanceID`; does not reset selection [S]; UUM-111110 corroborates selection persistence across search changes [I5] |
| Clicking a result keeps search active | **Silent** | **Silent** | Source does not call `ClearSearch` on list selection; `OnSelectionChange` keeps searching and frames within the list [S] |
| Clicking a folder in the folder tree during search | **Silent** | **Silent** | Source clears search for All / In Assets / In Packages; keeps it only for Selected folder [S] |
| F shortcut | Documented: "Frame selected (ie, show the selected asset in its containing folder)" [D3][D4][D6]; Tuanjie: "定格所选项..." [T2] | Documented [T2][T3] | Source command handler → `FrameObjectPrivate(Selection.activeInstanceID, ...)` [S]; UUM-31369 confirms it exits the filter [I2] |
| Asset Store / top-level-folder scopes mentioned in docs | Mentioned in ProjectView search-bar description | Mentioned | Not in the classic `SearchArea` enum (4 values). Likely provider/entry-point dependent; not investigated |

**Summary of documentation silence:** The official Manuals document how to **enter** search, the scope choices, the type/label filter syntax, and the F shortcut, and how to clear text (delete / x). They do **not** document: Esc for clearing, any two-stage Esc, flat vs tree result presentation, what happens to selection/focus after clearing, post-search locating/reveal/scroll, folder-vs-file behavior, multi-selection behavior, or clicking a result/folder-tree interaction. Those answers above come from Unity's own reference source and, where available, clearly-labeled tracker corroboration.

---

## 6. Version differences (Unity 2022.3 LTS vs Unity 6 vs Tuanjie 1.x)

1. **Manual wording only:**
   - Unity 2022.3 [D1] uses the "Search in the Editor" page with "A search term acts as a filter... appear in alphabetical order"; no scope-tab sentence.
   - Unity 6 [D2][D7] has a dedicated "Use Classic Search" page and says matches are listed "in tabs: All, In Packages, In Assets, and the current folder". The ProjectView search-bar sentence still lists All / top-level folders / selected folder / Asset Store, and F is unchanged [D4][D6].
   - Tuanjie 1.11 docs stay on the 2022.3-style wording [T1][T2].
2. **No relevant source-level behavior difference found** between `2022.3.62f1`, `6000.0.87f1` and `6000.3.9f1`: same `SearchArea` enum/default, same search-area labels, same `m_DidSelectSearchResult` → `FrameObjectPrivate(Selection.activeInstanceID)` → parent-folder frame path, same folder-tree click clearing search. Line numbers shift, logic does not.
3. **`7000.0.0b2` spot-check:** the clear→frame path is unchanged (`ProjectBrowser.cs` L2757-L2791), but `m_DidSelectSearchResult = entityIds.Length > 0 && m_SearchFilter.IsSearching();` (L1353) adds a non-empty-selection guard that 2022.3/6000.0/6000.3 do not have (`m_DidSelectSearchResult = m_SearchFilter.IsSearching();`). The difference concerns only the edge case where the list selection becomes empty while a search is active; normal result clicks take the same path.
4. **Tuanjie:** official release notes for 1.8.4, 1.10.0, 1.11.0 and 1.11.4 all declare Base Unity 2022.3.62f1 [T5-T8]. That supports treating Unity 2022.3 reference-source behavior as a strong baseline, but **no Tuanjie editor source or first-hand UI observation was available**, so Tuanjie 1.x parity for the interaction details above is **unverified**, not established.

---

## 7. What this implies for ProjectPanel / AssetLibraries Browser parity

The current plan text is in `docs/plan/project-panel/content-toolbar.md` §2.1 (search) and D18. The points below separate what is settled from what is a local design choice or assumption.

### 7.1 Settled by Manual and/or first-party source

- **Scope vocabulary/semantics:** Unity's classic scopes are **All / In Packages / In Assets / Selected folder** (the last shows the selected folder name(s) when folders are selected); default **In Assets**. Unity 6's manual calls them "tabs: All, In Packages, In Assets, and the current folder". Source `SearchArea` has exactly four values and the search list only supports paths under **`Assets`** and **`Packages`**. **"In Library" and "All includes Library" are not Unity/Tuanjie behavior**; if Kairos keeps them, label them as a Kairos extension.
- **Search results presentation:** in the two-pane layout the folder tree remains intact and results appear in the content/list area as a flat set of matches (`ShowObjectsInList`); in one-column layout the tree is replaced by the results list. The Manuals do not use "flat", but they also never describe filtering the folder tree.
- **Clicking a result does not exit search** and does not navigate the folder tree; it selects the asset(s) and records that a search result was clicked.
- **Exit-search locate:** when search ends after a result was selected (via X, deleting all text, Esc, or F), the **active item's containing folder** becomes the folder shown in two-column mode; the containing folder is framed in the folder tree (ancestors revealed), its contents are shown, and the active item is framed in the list (scroll/visibility). One-column mode frames the item in the asset tree. F does the same thing explicitly.
- **Folder results resolve to their parent**, exactly like files: clearing after clicking a folder result shows that folder in its parent folder, not inside it.
- **Only the active item is framed on exit**; the selection set is not rewritten. With multiple results selected across folders, the view goes to the active item's folder only.
- **Clicking a folder in the folder tree during an All / In Assets / In Packages search clears the search** and navigates to that folder (Selected folder scope is the exception).
- **No documented or source-level two-stage Esc.** Esc clears the search text and ends text editing; there is no second stage in the inspected code. The manual doesn't mention Esc at all.

### 7.2 Where the plan already aligns

- "默认 In Assets" and `Selected folder` (scope label + follows active folder) match the classic Unity scope model.
- "搜索结果显示在 Content，不过滤左树" matches the **two-column** source behavior (as long as Kairos's layout is analogous to two-column; docs do not use "flat").
- "退出搜索定位：展开其折叠的祖先目录、把 active 切到其所在目录（文件与文件夹都以父目录为所在目录）、保留整组选择、Tree 与 Content 都滚动到该行/格子" matches the source's parent-folder + active-item framing + selection retention model, with the layout caveat below.
- "双击文件结果搜索保留 / 文件夹结果导航并清空搜索" is consistent with the folder-open vs file-open split seen in the latest source (`7000.0.0b2` `ApplyProjectWindowListAreaFolderOpen`); this was not separately line-traced for 2022.3 / Unity 6 in this pass.
- "anchor 跟到定位项" has a natural analogue in Unity's `Selection.activeInstanceID` being the framed item.

### 7.3 Where the plan claims parity that the evidence does not support

1. **"All — 整个工程，含 Library（所有目录）" and "In Library" scope** — Unity/Tuanjie docs and classic source do **not** include a Library scope; Unity's "All" covers Assets and Packages, and "In Packages" is the package scope. This is the clearest wording/behavior mismatch with the stated "与 Unity/Tuanjie 一致".
2. **"Esc 两段"** — not documented; source Esc clears text and calls `EndEditing()`, which is already more than "clear text but stay editing". The second stage (release focus, then clear selection) is a Kairos design choice, not Unity/Tuanjie parity. The Manual does not even mention Esc.
3. **"搜索中单击树行仍更新 active / 选中" without qualification** — in Unity, clicking a folder row in the folder tree during an All / In Assets / In Packages search **clears the search** and navigates to that folder; search stays active only in Selected folder scope. If Kairos wants to keep the tree interactive without ending the search, that is a divergence.
4. **"Tree 和 Content 都滚动到该行/格子"** — Unity's two-pane folder tree contains folders only; on locate it scrolls/frames the **containing folder**, while the **file** is scrolled/framed in the content list. If Kairos's single tree also lists files, scrolling that tree to the file row has no direct Unity analogue; the closable parity contract is "active directory = containing folder (parent for folder results); active item visible/selected in Content; full selection retained".
5. **Calling the whole scheme "Unity/Tuanjie 一致"** — the documented parts are scope names/default, F, clearing via delete/x; the interaction details are source-derived and Tuanjie is unverified. Keep the sources' confidence split in requirement text.

### 7.4 Unresolved assumptions / what would settle them

- **First-hand Tuanjie 1.8.4 / 1.11 behavior** for every item in §3–§4. Docs mirror Unity 2022.3 and release notes state a 2022.3.62f1 base, but Tuanjie editor code may differ and was not observed. Highest-value manual checks: type a query in a two-column Project window; click a result; clear with X, Esc and by deleting text; repeat with a folder result; repeat with Ctrl-selected results in different folders; check whether the folder tree highlights the containing folder, whether ancestors expand, and whether the content list scrolls to the item.
- **Exact scrolling/expansion mechanics of `Frame`** in the folder tree vs asset tree (native code) and whether a folder result in one-column mode is merely selected or also expanded.
- **Which item is active for every multi-selection gesture** (Shift range, Ctrl+A, keyboard, Ctrl-click toggling). Source uses `Selection.activeInstanceID`; the "last selected" convention is documented for GameObjects, not assets.
- **Focus behavior after Esc**: source calls `EndEditing()`; whether the control keeps a focus outline and what a second Esc does were not observed or documented.
- **Unity 6.6/6.7 and 7000 visuals**: only 6000.0, 6000.3 and 7000.0.0b2 source were checked; the 7000 guard is noted, visual behavior not.
- **Advanced search engine / Unity Search window**: different UI and scope presentation; not covered by this note.

---

## 8. Sources

### Official Unity Manual / Scripting API

- [D1] Unity 2022.3 Manual — *Search in the Editor*: https://docs.unity3d.com/2022.3/Documentation/Manual/Searching.html
- [D2] Unity 6000.0 Manual — *Use Classic Search*: https://docs.unity3d.com/6000.0/Documentation/Manual/search-classic.html
- [D3] Unity 2022.3 Manual — *The Project window*: https://docs.unity3d.com/2022.3/Documentation/Manual/ProjectView.html
- [D4] Unity 6000.0 Manual — *Project window reference*: https://docs.unity3d.com/6000.0/Documentation/Manual/ProjectView.html
- [D5] Unity 6000.0 Manual — *Select GameObjects* ("active" object convention): https://docs.unity3d.com/6000.0/Documentation/Manual/SelectGameObjects.html
- [D6] Unity 6000.3 Manual — *Project window reference*: https://docs.unity3d.com/6000.3/Documentation/Manual/ProjectView.html
- [D7] Unity 6000.3 Manual — *Use Classic Search*: https://docs.unity3d.com/6000.3/Documentation/Manual/search-classic.html
- [D8] Unity 6000.0 Scripting API — *Selection.activeInstanceID*: https://docs.unity3d.com/6000.0/Documentation/ScriptReference/Selection-activeInstanceID.html

### Official Tuanjie Manual / release notes

- [T1] Tuanjie Manual (current, 1.11) — *在编辑器中搜索*: https://docs.unity.cn/cn/tuanjiemanual/Manual/Searching.html
- [T2] Tuanjie Manual (current, 1.11) — *Project 窗口*: https://docs.unity.cn/cn/tuanjiemanual/Manual/ProjectView.html
- [T3] Tuanjie Manual 1.10 — *Project 窗口*: https://docs.unity.cn/cn/tuanjiemanual/1.10/Manual/ProjectView.html
- [T4] Tuanjie Manual 1.8 — *Search in the Editor*: https://docs.unity.cn/cn/tuanjiemanual/1.8/Manual/Searching.html
- [T5] Tuanjie 1.11.0 release notes — "当前版本Base：Unity 2022.3.62f1": https://unity.cn/editor1-11-0/release-note
- [T6] Tuanjie 1.10.0 release notes — "当前版本Base：Unity 2022.3.62f1": https://unity.cn/editor1-10-0/release-note
- [T7] Tuanjie 1.8.4 release notes — "当前版本Base：Unity 2022.3.62f1": https://unity.cn/editor1-8-4/release-note
- [T8] Tuanjie 1.11.4 release notes — "当前版本Base：Unity 2022.3.62f1": https://unity.cn/editor1-11-4/release-note

### First-party reference source (UnityCsReference)

- [S1] `2022.3.62f1` — `Editor/Mono/ProjectBrowser.cs` (line refs in this note: L221-L227 search labels, L618-L699 search menu, L1220-L1251 list selection callback, L1247 `m_DidSelectSearchResult`, L1284-L1329 `OnSelectionChange`, L1895-L1904 FrameSelected, L2034-L2061 layout drawing, L2447-L2537 search field + `TopBarSearchSettingsChanged`, L2495-L2501 `UpdateSearchDelayed`, L2574-L2604 `ClearSearch` + `FolderTreeSelectionChanged`, L2912-L2964 `FrameObjectPrivate` + `FrameObjectInTwoColumnMode`): https://github.com/Unity-Technologies/UnityCsReference/blob/2022.3.62f1/Editor/Mono/ProjectBrowser.cs
- [S2] `2022.3.62f1` — `Editor/Mono/EditorGUI.cs` (L1226-L1251 Esc in `DoTextField`, L1893-L1913 `ToolbarSearchField` cancel button): https://github.com/Unity-Technologies/UnityCsReference/blob/2022.3.62f1/Editor/Mono/EditorGUI.cs
- [S3] `2022.3.62f1` — `Editor/Mono/ProjectWindow/SearchFilter.cs` (L17-L23 `SearchArea`, L53 default `InAssetsOnly`, L83-L97 `ClearSearch`): https://github.com/Unity-Technologies/UnityCsReference/blob/2022.3.62f1/Editor/Mono/ProjectWindow/SearchFilter.cs
- [S4] `2022.3.62f1` — `Editor/Mono/ObjectListArea.cs` (L227-L325 `InitForSearch` / `InitListAreaWithItems` / `ShowObjectsInList`, L282 "We only support assets under 'Assets' and 'Packages'"): https://github.com/Unity-Technologies/UnityCsReference/blob/2022.3.62f1/Editor/Mono/ObjectListArea.cs
- [S5] `2022.3.62f1` — `Editor/Mono/ProjectWindow/ProjectWindowUtil.cs` (`GetContainingFolder` at L811-L824): https://github.com/Unity-Technologies/UnityCsReference/blob/2022.3.62f1/Editor/Mono/ProjectWindow/ProjectWindowUtil.cs
- [S6] `6000.0.87f1` — `Editor/Mono/ProjectBrowser/ProjectBrowser.cs` (same behavior; e.g. L151 default search area, L222-L226 labels, L1250 `m_DidSelectSearchResult`, L2037-L2064 layout, L2506-L2540 `TopBarSearchSettingsChanged`, L2577-L2587 `ClearSearch`, L2589-L2605 `FolderTreeSelectionChanged`, L2915-L2967 frame path): https://github.com/Unity-Technologies/UnityCsReference/blob/6000.0.87f1/Editor/Mono/ProjectBrowser/ProjectBrowser.cs
- [S7] `6000.0.87f1` — `Editor/Mono/ObjectListArea.cs` (`ShowObjectsInList` at L318): https://github.com/Unity-Technologies/UnityCsReference/blob/6000.0.87f1/Editor/Mono/ObjectListArea.cs
- [S8] `6000.3.9f1` — `Editor/Mono/ProjectBrowser/ProjectBrowser.cs` (same behavior; L2540-L2544 flag + frame, L2607-L2644 `ClearSearch` + `FolderTreeSelectionChanged`, L2945-L2997 frame path): https://github.com/Unity-Technologies/UnityCsReference/blob/6000.3.9f1/Editor/Mono/ProjectBrowser/ProjectBrowser.cs
- [S9] `7000.0.0b2` — `Editor/Mono/ProjectBrowser/ProjectBrowser.cs` (L1353 non-empty check, L2761-L2764 clear→frame): https://github.com/Unity-Technologies/UnityCsReference/blob/7000.0.0b2/Editor/Mono/ProjectBrowser/ProjectBrowser.cs
- [S10] UnityCsReference repository: https://github.com/Unity-Technologies/UnityCsReference

### Unity Issue Tracker (official tracker; reporter-written repro = secondary evidence)

- [I1] UUM-125689 — *Project browser search area changes when maximing Game View*: https://issuetracker.unity3d.com/issues/project-browser-search-area-changes-when-maximing-game-view
- [I2] UUM-31369 — *Filtering is not disabled when expanding search results using "Frame Selected" or its shortcut "F" in the Project window*: https://issuetracker.unity3d.com/issues/filtering-is-not-disabled-when-expanding-search-results-using-frame-selected-or-its-shortcut-f-in-the-project-window
- [I3] UUM-28057 — *Escape key is not deleting the text in the Search bar in the Project window*: https://issuetracker.unity3d.com/issues/escape-key-is-not-deleting-the-text-in-the-search-bar-in-the-project-window
- [I4] UUM-43503 — *Different results in Search Field in Console and Project window when pressing the ESC key*: https://issuetracker.unity.com/issues/11993/different-results-in-search-field-in-console-and-project-window-when-pressing-the-esc-key
- [I5] UUM-111110 — *Project window selection is not updated when search term is changed*: https://issuetracker.unity.com/issues/15626/project-window-selection-is-not-updated-when-search-term-is-changed

### Unity Discussions (community; secondary)

- [C1] *Project tab search - navigate to folder / file?* (2016–2024): https://discussions.unity.com/t/project-tab-search-navigate-to-folder-file/620109
- [C2] *Project Window Search. Filter by Directory* (2022; a forum reply mentions the All / In Packages / In Assets / Folder search areas and the Advanced engine): https://discussions.unity.com/t/project-window-search-filter-by-directory/821810
