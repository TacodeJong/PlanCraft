"""Import an .mpp into Planner Premium through the Dataverse Web API.

Sign-in uses the public client published for Dataverse samples. The token stays
in the process and in the per-user MSAL cache. It is never printed.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import webbrowser
from pathlib import Path

from .errors import MppFillError
from .limits import MAX_FILE_BYTES
from .template_fix import milestone_percents, publish_schedule

# Org, app and calendar used by docs/PLANNER-IMPORT.md. Flags and environment
# variables override them.
DEFAULT_ORG = "https://orgc1fde974.crm4.dynamics.com"
DEFAULT_APP = "d5cbeb07-c54e-ed11-bba1-000d3abda444"
DEFAULT_CALENDAR = "d97b51d0-c54e-ed11-bba2-000d3abb10e5"
# Vaste duur. Planner keeps the duration from the file instead of recalculating it from work.
FIXED_DURATION = 192350001
# Dynamics 365 Example Client Application, Microsoft's public Dataverse sample client. No secret.
_CLIENT_ID = "51f81489-12ee-4a9e-aaae-a2591f45987d"
_GUID = re.compile(r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$")
# Tasks tab on the Information form (label "Taken"). The form opens it when the
# address carries TabToFocus. Loading that tab lists the plan in Planner Premium.
_TASKS_TAB = "PexWebTab"


def push_project(
    mpp: Path,
    org: str,
    calendar_id: str,
    name: str,
    app_id: str = DEFAULT_APP,
    buckets: list[tuple[str, str, str]] | None = None,
    bucket_gaps: list[str] | None = None,
) -> str:
    """Upload `mpp` into a new Planner project. Returns the new project id.

    `buckets` is `(task name, bucket name, planner task id)` in plan order.
    The task id is used only when every one of them is a task of this new
    project. A send creates the project, so the ids stored on an earlier
    project do not match and the tasks are paired by name.
    """
    org = _org(org)
    calendar_id = _guid(calendar_id, "calendar")
    app_id = _guid(app_id, "app")
    data, marks = _prepared(mpp)
    token = _token(org)
    manager = _whoami(org, token)
    staging = _create_staging(org, token, name, calendar_id, manager)
    _upload(org, token, staging, mpp.name, data)
    project_id, warnings = _import(org, token, staging)
    link = project_url(org, app_id, project_id)
    print(f"Project {project_id}")
    print(link)
    for code, count in sorted(warnings.items()):
        print(f"- {code}: {count}")
    _wait_for_schedule(org, token, project_id)
    _correct_milestone_progress(org, token, project_id, marks)
    _place_buckets(org, token, project_id, buckets or [], bucket_gaps or [])
    _open_project(link)
    return project_id


def project_url(org: str, app_id: str, project_id: str) -> str:
    """Power App page for the project, opened on the Tasks tab.

    The project id from the import is the record id. The form's own loader reads
    TabToFocus and selects that tab. Loading the Tasks tab is what lists the plan
    in Planner Premium.
    """
    focus = urllib.parse.quote(f"TabToFocus={_TASKS_TAB}")
    return (
        f"{org}/main.aspx?appid={app_id}&pagetype=entityrecord&etn=msdyn_project&id={project_id}&extraqs={focus}"
    )


def _open_project(url: str) -> None:
    try:
        opened = webbrowser.open(url)
    except OSError:
        opened = False
    if opened:
        print("Opened the Tasks tab so Planner Premium can list the plan.")
        return
    print("Open the link above on the Tasks tab so Planner Premium can list the plan.")


def staging_body(name: str, calendar_id: str, manager_id: str) -> dict:
    """JSON body for a new import row. Lookups use the navigation property."""
    return {
        "msdyn_projectname": name,
        "msdyn_projectschedulemode": FIXED_DURATION,
        "msdyn_importtonewproject": True,
        "msdyn_projectWorkHourTemplate@odata.bind": f"/msdyn_workhourtemplates({calendar_id})",
        "msdyn_Projectmanager@odata.bind": f"/systemusers({manager_id})",
    }


def parse_import(payload: dict) -> tuple[str, int, dict]:
    """Return project id, importStatus and the warning counts from ImportProjectV2."""
    project_id = str(payload.get("ProjectId") or "")
    raw = payload.get("Result") or "{}"
    try:
        result = json.loads(raw) if isinstance(raw, str) else raw
    except json.JSONDecodeError as exc:
        raise MppFillError("Planner returned an import result that is not JSON") from exc
    if not isinstance(result, dict):
        raise MppFillError("Planner returned an import result that is not a record")
    status = result.get("importStatus")
    warnings = result.get("importMppWarnings") or {}
    if not isinstance(warnings, dict):
        warnings = {}
    return project_id, status if isinstance(status, int) else -1, {str(k): v for k, v in warnings.items()}


def _prepared(path: Path) -> tuple[bytes, list[tuple[str, int]]]:
    """Copy the file, apply the Planner date fix, and return the bytes and milestone percents."""
    if not path.is_file():
        raise MppFillError(f"{path} is not a file")
    if path.stat().st_size > MAX_FILE_BYTES:
        raise MppFillError(f"{path} is larger than {MAX_FILE_BYTES} bytes")
    try:
        with tempfile.TemporaryDirectory() as folder:
            copy = Path(folder) / path.name
            shutil.copyfile(path, copy)
            publish_schedule(copy)
            return copy.read_bytes(), milestone_percents(copy)
    except OSError as exc:
        raise MppFillError(f"cannot prepare {path}: {exc.strerror or exc}") from exc


def _org(value: str) -> str:
    org = value.strip().rstrip("/")
    if not org.startswith("https://") or not org.endswith(".dynamics.com"):
        raise MppFillError("the Planner address must be an https Dynamics URL")
    return org


def _guid(value: str, label: str) -> str:
    text = value.strip().strip("{}")
    if not _GUID.match(text):
        raise MppFillError(f"the {label} id is not a GUID")
    return text


def _token(org: str) -> str:
    try:
        import msal
    except ImportError as exc:
        raise MppFillError("sign-in needs the msal package; install it with pip install msal") from exc
    cache = msal.SerializableTokenCache()
    store = _cache_path()
    if store.is_file():
        try:
            cache.deserialize(store.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            cache = msal.SerializableTokenCache()
    app = msal.PublicClientApplication(
        _CLIENT_ID,
        authority=f"https://login.microsoftonline.com/{_tenant(org)}",
        token_cache=cache,
    )
    scopes = [f"{org}/user_impersonation"]
    result = None
    accounts = app.get_accounts()
    if accounts:
        result = app.acquire_token_silent(scopes, account=accounts[0])
    if not result:
        # Device-code sign-in is refused by this organisation's access policy.
        print("A browser window will open so you can sign in.")
        result = app.acquire_token_interactive(scopes)
    if cache.has_state_changed:
        _write_cache(store, cache.serialize())
    token = result.get("access_token") if isinstance(result, dict) else None
    if not token:
        raise MppFillError(_auth_error(result if isinstance(result, dict) else {}))
    return token


def tenant_from_header(header: str) -> str:
    """Read the Azure tenant id from a Dataverse WWW-Authenticate header."""
    found = re.search(r"login\.microsoftonline\.com/([0-9a-fA-F-]{36})", header or "")
    if found is None or not _GUID.match(found.group(1)):
        return ""
    return found.group(1)


def _tenant(org: str) -> str:
    override = os.environ.get("MPPFILL_TENANT", "").strip()
    if override:
        return _guid(override, "tenant")
    request = urllib.request.Request(f"{org}/api/data/v9.2/", method="GET")
    header = ""
    try:
        urllib.request.urlopen(request, timeout=30)
    except urllib.error.HTTPError as exc:
        header = exc.headers.get("WWW-Authenticate") or ""
    except urllib.error.URLError as exc:
        raise MppFillError(f"cannot reach Planner ({exc.reason})") from exc
    tenant = tenant_from_header(header)
    if not tenant:
        raise MppFillError("Planner did not name its sign-in directory")
    return tenant


def _cache_path() -> Path:
    root = os.environ.get("LOCALAPPDATA") or str(Path.home())
    return Path(root) / "mppfill" / "msal-cache.bin"


def _write_cache(path: Path, text: str) -> None:
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    except OSError as exc:
        raise MppFillError(f"cannot store the sign-in cache: {exc.strerror or exc}") from exc


def _auth_error(result: dict) -> str:
    detail = result.get("error_description") or result.get("error") or "sign-in failed"
    text = str(detail).split("\n", 1)[0]
    return text[:300]


def _whoami(org: str, token: str) -> str:
    status, body = _call("GET", f"{org}/api/data/v9.2/WhoAmI", token)
    payload = _json(status, body)
    user = payload.get("UserId")
    if not isinstance(user, str) or not _GUID.match(user):
        raise MppFillError("Planner did not return the signed-in user")
    return user


def _create_staging(org: str, token: str, name: str, calendar_id: str, manager_id: str) -> str:
    status, body = _call(
        "POST",
        f"{org}/api/data/v9.2/msdyn_projectimportstagings",
        token,
        json.dumps(staging_body(name, calendar_id, manager_id)).encode("utf-8"),
        {"Content-Type": "application/json", "Prefer": "return=representation"},
    )
    payload = _json(status, body)
    staging = payload.get("msdyn_projectimportstagingid")
    if not isinstance(staging, str):
        raise MppFillError("Planner did not open an import row")
    return staging


def _upload(org: str, token: str, staging: str, filename: str, data: bytes) -> None:
    status, body = _call(
        "PATCH",
        f"{org}/api/data/v9.2/msdyn_projectimportstagings({staging})/msdyn_importedmppfile",
        token,
        data,
        {"Content-Type": "application/octet-stream", "x-ms-file-name": Path(filename).name},
    )
    if status not in (204, 200):
        raise MppFillError(_http_error(status, body))


def _import(org: str, token: str, staging: str) -> tuple[str, dict]:
    status, body = _call(
        "POST",
        f"{org}/api/data/v9.2/msdyn_projectimportstagings({staging})/Microsoft.Dynamics.CRM.msdyn_ImportProjectV2",
        token,
        b"{}",
        {"Content-Type": "application/json"},
    )
    payload = _json(status, body)
    project_id, import_status, warnings = parse_import(payload)
    if import_status != 201 or not _GUID.match(project_id):
        raise MppFillError(failure_message(payload))
    return project_id, warnings


def failure_message(payload: dict) -> str:
    """Text for a failed ImportProjectV2 response. No token and no long dump."""
    raw = payload.get("Result") or "{}"
    try:
        result = json.loads(raw) if isinstance(raw, str) else raw
    except json.JSONDecodeError:
        result = None
    message = ""
    status = -1
    if isinstance(result, dict):
        message = str(result.get("message") or "").replace("\n", " ").strip()
        if isinstance(result.get("importStatus"), int):
            status = result["importStatus"]
    if len(message) > 300:
        message = message[:300]
    if message:
        return message
    return f"Planner did not import the file (status {status})"


def schedule_ready(finish: str) -> bool:
    """The schedule service fills the project finish a few seconds after import."""
    return bool(finish)


def _wait_for_schedule(org: str, token: str, project_id: str) -> None:
    deadline = time.monotonic() + 30
    start = finish = ""
    lines: list[str] = []
    while True:
        start, finish = _read_schedule(org, token, project_id)
        lines = _report_tasks(org, token, project_id)
        if schedule_ready(finish) or time.monotonic() >= deadline:
            break
        time.sleep(2)
    if schedule_ready(finish) and not lines and time.monotonic() < deadline:
        time.sleep(2)
        lines = _report_tasks(org, token, project_id)
    if start or finish:
        print(f"schedule {start} – {finish}")
    for line in lines:
        print(line)


def _read_schedule(org: str, token: str, project_id: str) -> tuple[str, str]:
    status, body = _call(
        "GET",
        f"{org}/api/data/v9.2/msdyn_projects({project_id})?$select=msdyn_scheduledstart,msdyn_finish",
        token,
    )
    if status != 200:
        return "", ""
    try:
        payload = json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return "", ""
    if not isinstance(payload, dict):
        return "", ""
    return str(payload.get("msdyn_scheduledstart") or ""), str(payload.get("msdyn_finish") or "")


# Names from docs/PLANNER-IMPORT.md. A longer subject still matches on this prefix.
_CHECK_PREFIXES = (
    "controles en correcties administratie",
    "afsluiting van de administratie",
    "controle op de boekingen.",
    "de eerste verwerking van memoboekingen",
    "de laatste memoboekingen",
)


def check_lines(rows: list) -> list[str]:
    """Start and finish for the tasks the working import is checked against."""
    lines: list[str] = []
    seen: set[str] = set()
    for row in rows:
        if not isinstance(row, dict):
            continue
        subject = str(row.get("msdyn_subject") or "")
        key = subject.casefold()
        prefix = next((item for item in _CHECK_PREFIXES if key.startswith(item)), "")
        if not prefix or prefix in seen:
            continue
        seen.add(prefix)
        start = row.get("msdyn_scheduledstart") or ""
        finish = row.get("msdyn_scheduledend") or ""
        lines.append(f"{subject}: {start} – {finish}")
    return lines


def milestone_updates(marks: list[tuple[str, int]], rows: list) -> list[tuple[str, float]]:
    """Pair each milestone with the imported row of the same name.

    Returns `(task id, progress)` where progress is 0 or 1. A row already at that
    progress is left out. Duplicate names are paired in the order both lists
    provide them.
    """
    waiting: dict[str, list[dict]] = {}
    for row in rows:
        if not isinstance(row, dict) or not _imported_milestone(row):
            continue
        task_id = str(row.get("msdyn_projecttaskid") or "")
        if not _GUID.match(task_id):
            continue
        name = _task_name(row.get("msdyn_subject"))
        waiting.setdefault(name, []).append(row)
    updates: list[tuple[str, float]] = []
    for name, percent in marks:
        queue = waiting.get(_task_name(name))
        if not queue:
            continue
        row = queue.pop(0)
        target = 1.0 if percent >= 100 else 0.0
        current = _progress_fraction(row.get("msdyn_progress"))
        if current is not None and abs(current - target) < 0.001:
            continue
        updates.append((str(row.get("msdyn_projecttaskid")), target))
    return updates


def _task_name(value: object) -> str:
    return " ".join(str(value or "").casefold().split())


def _imported_milestone(row: dict) -> bool:
    if row.get("msdyn_summary") is True:
        return False
    if row.get("msdyn_ismilestone") is True:
        return True
    duration = row.get("msdyn_duration")
    return duration == 0 or duration == 0.0


def _progress_fraction(value: object) -> float | None:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    number = float(value)
    if number > 1:
        number /= 100.0
    if number < 0:
        return 0.0
    if number > 1:
        return 1.0
    return number


def progress_entity(task_id: str, progress: float) -> dict:
    """Schedule update for one task. Progress is 0 or 1, which is 0% or 100%."""
    return {
        "@odata.type": "Microsoft.Dynamics.CRM.msdyn_projecttask",
        "msdyn_projecttaskid": task_id,
        "msdyn_progress": 1.0 if progress >= 1 else 0.0,
    }


# The four buckets Planner Premium shows. A board column is already one of these names
# by the time it is written into the XML.
_BUCKETS = {
    "not started": "Not Started",
    "niet gestart": "Not Started",
    "next up": "Next up",
    "started": "Next up",
    "gestart": "Next up",
    "in progress": "In progress",
    "bezig": "In progress",
    "done": "Done",
    "gereed": "Done",
}


def canonical_bucket(name: object) -> str:
    """One of the four Planner bucket names, or empty when `name` is not one of them."""
    return _BUCKETS.get(" ".join(str(name or "").casefold().split()), "")


def task_buckets(tasks: list) -> tuple[list[tuple[str, str, str]], list[str]]:
    """`(name, bucket, planner task id)` in task order, and one note per unmapped column.

    The project summary row (uid 0) is not a task Planner places. A task id that is
    not a GUID is left blank. The same column is noted once.
    """
    marks: list[tuple[str, str, str]] = []
    gaps: list[str] = []
    seen: set[str] = set()
    for task in tasks:
        if getattr(task, "uid", None) == 0:
            continue
        bucket = canonical_bucket(getattr(task, "bucket", ""))
        gap = " ".join(str(getattr(task, "bucket_gap", "") or "").split())
        if not bucket:
            if gap:
                key = gap.casefold()
                if key not in seen:
                    seen.add(key)
                    label = gap if len(gap) <= 80 else gap[:80]
                    gaps.append(f"{label}: that board column has no Planner bucket")
            continue
        task_id = str(getattr(task, "planner_task_id", "") or "").strip()
        if not _GUID.match(task_id):
            task_id = ""
        marks.append((str(getattr(task, "name", "") or ""), bucket, task_id))
    return marks, gaps


def pair_buckets(rows: list) -> dict[str, str]:
    """Map a canonical bucket name to `msdyn_projectbucketid`.

    Names match without case. The first id for a name wins. A row without a
    GUID, or a name that is not one of the four buckets, is left out.
    """
    found: dict[str, str] = {}
    for row in rows:
        if not isinstance(row, dict):
            continue
        bucket_id = str(row.get("msdyn_projectbucketid") or "")
        if not _GUID.match(bucket_id):
            continue
        name = canonical_bucket(row.get("msdyn_name"))
        if not name or name in found:
            continue
        found[name] = bucket_id
    return found


def bucket_entity(task_id: str, bucket_id: str) -> dict:
    """Schedule update that places one task in a bucket. No token."""
    return {
        "@odata.type": "Microsoft.Dynamics.CRM.msdyn_projecttask",
        "msdyn_projecttaskid": task_id,
        "msdyn_projectbucket@odata.bind": f"/msdyn_projectbuckets({bucket_id})",
    }


def bucket_request(task_id: str, bucket_id: str, operation: str) -> dict:
    """Body of one `msdyn_PssUpdateV1` call inside an operation set."""
    return {"Entity": bucket_entity(task_id, bucket_id), "OperationSetId": operation}


def bucket_updates(
    marks: list[tuple[str, str, str]],
    rows: list,
    buckets: dict[str, str],
) -> tuple[list[tuple[str, str]], list[str]]:
    """Pair each mark with an imported task and a bucket id.

    `marks` is `(task name, bucket name, planner task id)` in plan order.
    `rows` are `msdyn_projecttask` records. `buckets` maps a canonical bucket
    name to `msdyn_projectbucketid`.

    When every mark carries a task id, and every one of those ids is in `rows`,
    the ids are the pairing. That is the stored map, and only when it names
    tasks of this project. Otherwise names are paired in order, duplicates
    included, the same way milestone percent is. A missing bucket still consumes
    its row, so the next task of the same name is not given the earlier row.
    A bucket this project does not have is skipped and named in the notes.
    """
    notes: list[str] = []
    usable: list[tuple[str, str, str]] = []
    for name, bucket, task_id in marks:
        canon = canonical_bucket(bucket)
        if canon:
            usable.append((str(name), canon, str(task_id or "")))
    if not usable:
        return [], notes
    # Pair first, including a bucket this project does not have, so a later task
    # with the same name still meets the row that belongs to it.
    by_id = _row_ids(rows)
    paired: list[tuple[str, str]] = []
    if all(_GUID.match(task_id) and task_id.casefold() in by_id for _, _, task_id in usable):
        for _, canon, task_id in usable:
            found = by_id.get(task_id.casefold())
            if found:
                paired.append((found, canon))
    else:
        waiting: dict[str, list[dict]] = {}
        for row in rows:
            if not isinstance(row, dict):
                continue
            task_id = str(row.get("msdyn_projecttaskid") or "")
            if not _GUID.match(task_id):
                continue
            waiting.setdefault(_task_name(row.get("msdyn_subject")), []).append(row)
        for name, canon, _ in usable:
            queue = waiting.get(_task_name(name))
            if not queue:
                continue
            row = queue.pop(0)
            paired.append((str(row.get("msdyn_projecttaskid")), canon))
    updates: list[tuple[str, str]] = []
    missing: list[str] = []
    for task_id, canon in paired:
        bucket_id = buckets.get(canon) or ""
        if not bucket_id:
            if canon not in missing:
                missing.append(canon)
            continue
        updates.append((task_id, bucket_id))
    for canon in missing:
        notes.append(f"{canon}: that bucket is not on this project")
    return updates, notes


def _row_ids(rows: list) -> dict[str, str]:
    found: dict[str, str] = {}
    for row in rows:
        if not isinstance(row, dict):
            continue
        task_id = str(row.get("msdyn_projecttaskid") or "")
        if _GUID.match(task_id):
            found.setdefault(task_id.casefold(), task_id)
    return found


def _correct_milestone_progress(org: str, token: str, project_id: str, marks: list[tuple[str, int]]) -> None:
    """Write each milestone's percent onto the imported task.

    The importer stores a milestone as 100% complete. A direct save of 0 is
    then recalculated from the completed effort and comes back as 100%. The
    schedule update is what sets the checkbox and the % bar.
    """
    if not marks:
        return
    rows = _milestone_rows(org, token, project_id)
    updates = milestone_updates(marks, rows)
    if not updates:
        return
    if _send_progress(org, token, project_id, updates):
        open_count = sum(1 for _, progress in updates if progress == 0.0)
        done_count = len(updates) - open_count
        print(f"Milestones: {open_count} set to 0%, {done_count} left at 100%.")
        return
    print("Milestones kept the importer's percent. Planner did not accept the 0% update.")


def _send_progress(org: str, token: str, project_id: str, updates: list[tuple[str, float]]) -> bool:
    """Send milestone percents through the project schedule. Leaves dates alone."""
    sent = False
    for batch in _batches(updates, 200):
        operation = _open_operation_set(org, token, project_id)
        if not operation:
            return False
        accepted = True
        for task_id, progress in batch:
            status, _body = _call(
                "POST",
                f"{org}/api/data/v9.2/msdyn_PssUpdateV1",
                token,
                json.dumps({"Entity": progress_entity(task_id, progress), "OperationSetId": operation}).encode("utf-8"),
                {"Content-Type": "application/json"},
            )
            if status not in (200, 204):
                accepted = False
                break
        if not accepted or not _execute_operation_set(org, token, operation):
            _abandon_operation_set(org, token, operation)
            return False
        sent = True
    return sent


def _batches(items: list[tuple[str, float]], size: int) -> list[list[tuple[str, float]]]:
    return _chunks(items, size)


def _chunks(items: list, size: int) -> list:
    step = size if size > 0 else 1
    return [items[start:start + step] for start in range(0, len(items), step)]


def _place_buckets(
    org: str,
    token: str,
    project_id: str,
    marks: list[tuple[str, str, str]],
    gaps: list[str],
) -> None:
    """Read this project's buckets and place each imported task. No new bucket is created."""
    for gap in gaps:
        text = " ".join(str(gap).split())
        if text:
            print(f"- {text[:300]}")
    if not marks:
        return
    bucket_rows = _project_list(org, token, project_id, "msdyn_projectbuckets", "msdyn_projectbucketid,msdyn_name")
    if bucket_rows is None:
        print("- Planner did not return the buckets for this project")
        return
    task_rows = _project_list(org, token, project_id, "msdyn_projecttasks", "msdyn_projecttaskid,msdyn_subject")
    if task_rows is None:
        print("- Planner did not return the tasks for this project")
        return
    updates, notes = bucket_updates(marks, task_rows, pair_buckets(bucket_rows))
    for note in notes:
        print(f"- {note}")
    if not updates:
        return
    if _send_buckets(org, token, project_id, updates):
        print(f"Buckets: {len(updates)} tasks placed.")
        return
    print("- Planner did not accept the bucket update")


def _send_buckets(org: str, token: str, project_id: str, updates: list[tuple[str, str]]) -> bool:
    """Send bucket placements through the same operation set the milestone percent uses."""
    sent = False
    for batch in _chunks(updates, 200):
        operation = _open_operation_set(org, token, project_id, "Task board buckets")
        if not operation:
            return False
        accepted = True
        for task_id, bucket_id in batch:
            status, _body = _call(
                "POST",
                f"{org}/api/data/v9.2/msdyn_PssUpdateV1",
                token,
                json.dumps(bucket_request(task_id, bucket_id, operation)).encode("utf-8"),
                {"Content-Type": "application/json"},
            )
            if status not in (200, 204):
                accepted = False
                break
        if not accepted or not _execute_operation_set(org, token, operation):
            _abandon_operation_set(org, token, operation)
            return False
        sent = True
    return sent


def _project_list(org: str, token: str, project_id: str, collection: str, select: str) -> list | None:
    query = urllib.parse.quote(f"_msdyn_project_value eq {project_id}")
    url = f"{org}/api/data/v9.2/{collection}?$select={select}&$filter={query}"
    try:
        return _pages(org, token, url)
    except MppFillError:
        return None


def _open_operation_set(org: str, token: str, project_id: str, description: str = "Milestone percent from the plan") -> str:
    status, body = _call(
        "POST",
        f"{org}/api/data/v9.2/msdyn_CreateOperationSetV1",
        token,
        json.dumps({"ProjectId": project_id, "Description": description}).encode("utf-8"),
        {"Content-Type": "application/json"},
    )
    if status not in (200, 201):
        return ""
    return _operation_id(body)


def _execute_operation_set(org: str, token: str, operation: str) -> bool:
    status, _body = _call(
        "POST",
        f"{org}/api/data/v9.2/msdyn_ExecuteOperationSetV1",
        token,
        json.dumps({"OperationSetId": operation}).encode("utf-8"),
        {"Content-Type": "application/json"},
    )
    return status in (200, 204)


def _abandon_operation_set(org: str, token: str, operation: str) -> None:
    _call(
        "POST",
        f"{org}/api/data/v9.2/msdyn_AbandonOperationSetV1",
        token,
        json.dumps({"OperationSetId": operation}).encode("utf-8"),
        {"Content-Type": "application/json"},
    )


def _operation_id(body: bytes) -> str:
    try:
        payload = json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return ""
    if not isinstance(payload, dict):
        return ""
    for key in ("OperationSetId", "operationSetId"):
        found = str(payload.get(key) or "")
        if _GUID.match(found):
            return found
    nested = payload.get("OperationSetResponse")
    if isinstance(nested, str):
        return _operation_id(nested.encode("utf-8"))
    return ""


def project_choices(payload: dict) -> list[tuple[str, str, str]]:
    """`(id, createdon, name)` from one page of `msdyn_projects`."""
    return _records(payload, "msdyn_projectid", "createdon", "msdyn_subject")


def task_choices(payload: dict) -> list[tuple[str, str, str]]:
    """`(id, yyyy-mm-dd or '-', name)` from one page of `msdyn_projecttasks`."""
    value = payload.get("value") if isinstance(payload, dict) else None
    if not isinstance(value, list):
        return []
    out: list[tuple[str, str, str]] = []
    for row in value:
        if not isinstance(row, dict):
            continue
        task_id = str(row.get("msdyn_projecttaskid") or "")
        if not _GUID.match(task_id):
            continue
        out.append((task_id, _day(row.get("msdyn_scheduledstart")), _line_name(row.get("msdyn_subject"))))
    return out


def projects_query(org: str) -> str:
    """URL for the twenty newest projects. The sort words are encoded: urllib rejects a raw space."""
    select = "msdyn_projectid,msdyn_subject,createdon"
    order = urllib.parse.quote("createdon desc")
    return f"{org}/api/data/v9.2/msdyn_projects?$select={select}&$orderby={order}&$top=20"


def list_projects(org: str) -> list[tuple[str, str, str]]:
    """The twenty newest Planner projects: id, created time, name."""
    org = _org(org)
    token = _token(org)
    return project_choices({"value": _pages(org, token, projects_query(org))})[:20]


def list_task_rows(org: str, project_id: str) -> list[tuple[str, str, str]]:
    """Every task in one Planner project: id, start day, name."""
    org = _org(org)
    project_id = _guid(project_id, "project")
    token = _token(org)
    filt = urllib.parse.quote(f"_msdyn_project_value eq {project_id}")
    select = "msdyn_projecttaskid,msdyn_subject,msdyn_scheduledstart"
    url = f"{org}/api/data/v9.2/msdyn_projecttasks?$select={select}&$filter={filt}"
    return task_choices({"value": _pages(org, token, url)})


def _records(payload: dict, id_key: str, when_key: str, name_key: str) -> list[tuple[str, str, str]]:
    value = payload.get("value") if isinstance(payload, dict) else None
    if not isinstance(value, list):
        return []
    out: list[tuple[str, str, str]] = []
    for row in value:
        if not isinstance(row, dict):
            continue
        item_id = str(row.get(id_key) or "")
        if not _GUID.match(item_id):
            continue
        created = str(row.get(when_key) or "")
        out.append((item_id, created, _line_name(row.get(name_key))))
    return out


def _pages(org: str, token: str, url: str) -> list:
    rows: list = []
    seen: set[str] = set()
    for _ in range(8):
        if url in seen or len(rows) >= 2000:
            break
        seen.add(url)
        status, body = _call("GET", url, token)
        if status != 200:
            raise MppFillError(_http_error(status, body))
        try:
            payload = json.loads(body.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as exc:
            raise MppFillError("Planner returned a list that is not JSON") from exc
        if not isinstance(payload, dict):
            raise MppFillError("Planner returned a list that is not a record")
        value = payload.get("value")
        if isinstance(value, list):
            rows.extend(item for item in value if isinstance(item, dict))
        nxt = payload.get("@odata.nextLink")
        if not isinstance(nxt, str) or not nxt.startswith(f"{org}/"):
            break
        url = nxt
    return rows


def _day(value: object) -> str:
    text = str(value or "")
    head = text[:10]
    if len(head) == 10 and head[4:5] == "-" and head[7:8] == "-" and head.replace("-", "").isdigit():
        return head
    return "-"


def _line_name(value: object) -> str:
    text = " ".join(str(value or "").split())
    if len(text) > 800:
        text = text[:800]
    return text or "(no name)"


def _milestone_rows(org: str, token: str, project_id: str) -> list:
    query = urllib.parse.quote(f"_msdyn_project_value eq {project_id}")
    select = "msdyn_projecttaskid,msdyn_subject,msdyn_progress,msdyn_ismilestone,msdyn_summary,msdyn_duration"
    status, body = _call(
        "GET",
        f"{org}/api/data/v9.2/msdyn_projecttasks?$select={select}&$filter={query}",
        token,
    )
    if status != 200:
        return []
    try:
        payload = json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return []
    rows = payload.get("value") if isinstance(payload, dict) else None
    return rows if isinstance(rows, list) else []


def _report_tasks(org: str, token: str, project_id: str) -> list[str]:
    query = urllib.parse.quote(f"_msdyn_project_value eq {project_id}")
    status, body = _call(
        "GET",
        f"{org}/api/data/v9.2/msdyn_projecttasks?$select=msdyn_subject,msdyn_scheduledstart,msdyn_scheduledend&$filter={query}",
        token,
    )
    if status != 200:
        return []
    try:
        payload = json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return []
    rows = payload.get("value") if isinstance(payload, dict) else None
    if not isinstance(rows, list):
        return []
    return check_lines(rows)


def _call(method: str, url: str, token: str, data: bytes | None = None, headers: dict | None = None) -> tuple[int, bytes]:
    request = urllib.request.Request(url, data=data, method=method)
    request.add_header("Authorization", f"Bearer {token}")
    request.add_header("Accept", "application/json")
    request.add_header("OData-MaxVersion", "4.0")
    request.add_header("OData-Version", "4.0")
    for key, value in (headers or {}).items():
        request.add_header(key, value)
    try:
        with urllib.request.urlopen(request, timeout=180) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as exc:
        detail = exc.read()
        return exc.code, detail
    except urllib.error.URLError as exc:
        raise MppFillError(f"cannot reach Planner ({exc.reason})") from exc


def _json(status: int, body: bytes) -> dict:
    if status not in (200, 201):
        raise MppFillError(_http_error(status, body))
    try:
        payload = json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise MppFillError("Planner returned a response that is not JSON") from exc
    if not isinstance(payload, dict):
        raise MppFillError("Planner returned a response that is not a record")
    return payload


def _http_error(status: int, body: bytes) -> str:
    message = ""
    try:
        payload = json.loads(body.decode("utf-8"))
        error = payload.get("error") if isinstance(payload, dict) else None
        if isinstance(error, dict):
            message = str(error.get("message") or "")
    except (UnicodeDecodeError, json.JSONDecodeError):
        message = ""
    message = message.replace("\n", " ").strip()
    if len(message) > 300:
        message = message[:300]
    if message:
        return f"Planner returned {status}: {message}"
    return f"Planner returned {status}"
