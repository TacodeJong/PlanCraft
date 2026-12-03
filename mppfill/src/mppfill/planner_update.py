"""Update one linked Planner Premium project with only the fields that differ.

A task that already matches is left out of the operation set. A field that
already matches is left out of that task's request. Custom grid columns
(row mark, bar color, and the rest) are not on the schedule API, so they
are not sent. Resource rows are not sent either: Planner's team members are
people, and a name match would assign the wrong person.
"""

from __future__ import annotations

import json
import uuid
from datetime import datetime, timedelta
from urllib.parse import quote

from .errors import MppFillError
from .planner import (
    _GUID,
    _abandon_operation_set,
    _call,
    _chunks,
    _execute_operation_set,
    _guid,
    _http_error,
    _open_operation_set,
    _org,
    _pages,
    _token,
    canonical_bucket,
    pair_buckets,
)

_DAY = 480
_NOTES = 20000
# MSPDI link type, which is also msdyn_projecttaskdependencylinktype on Project for the web.
_LINK = {"FF": 0, "FS": 1, "SF": 2, "SS": 3}
_LABELS = (
    ("msdyn_subject", "name"),
    ("msdyn_start", "start"),
    ("msdyn_duration", "duration"),
    ("msdyn_progress", "percent"),
    ("msdyn_descriptionplaintext", "notes"),
    ("msdyn_outlinelevel", "outline"),
    ("msdyn_parenttask@odata.bind", "parent"),
    ("msdyn_parenttask", "parent"),
    ("msdyn_projectbucket@odata.bind", "bucket"),
)
_TASK_SELECTS = (
    "msdyn_projecttaskid,msdyn_subject,msdyn_start,msdyn_duration,msdyn_progress,"
    "msdyn_descriptionplaintext,msdyn_outlinelevel,msdyn_summary,msdyn_ismilestone,"
    "_msdyn_parenttask_value,_msdyn_projectbucket_value",
    "msdyn_projecttaskid,msdyn_subject,msdyn_scheduledstart,msdyn_duration,msdyn_progress,"
    "msdyn_outlinelevel,msdyn_summary,msdyn_ismilestone,_msdyn_parenttask_value,_msdyn_projectbucket_value",
    "msdyn_projecttaskid,msdyn_subject,msdyn_start,msdyn_duration,msdyn_progress,"
    "msdyn_outlinelevel,_msdyn_parenttask_value,_msdyn_projectbucket_value",
)


def collapsed(value: object) -> str:
    return " ".join(str(value or "").split())


def notes_text(value: object) -> str:
    text = str(value or "").replace("\r\n", "\n").replace("\r", "\n").strip()
    if len(text) > _NOTES:
        text = text[:_NOTES]
    return text


def clock_of(value: object) -> datetime | None:
    """The clock as written, with a trailing Z or a fraction of a second removed."""
    if isinstance(value, datetime):
        return value.replace(tzinfo=None, microsecond=0)
    text = str(value or "").strip()
    if text.endswith("Z"):
        text = text[:-1]
    if "." in text:
        text = text.split(".", 1)[0]
    for fmt in ("%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M"):
        try:
            return datetime.strptime(text, fmt)
        except ValueError:
            continue
    return None


def format_start(local: datetime, offset_hours: int) -> str:
    sent = local + timedelta(hours=offset_hours)
    return sent.strftime("%Y-%m-%dT%H:%M:%SZ")


def clock_offset(pairs: list[tuple[datetime, datetime]]) -> int:
    """Whole hours added to a local clock to land on the clock Planner stored.

    The plan has no time zone. Planner stores UTC. When every compared task is
    the same whole number of hours away, that gap is the zone, not an edit.
    """
    votes: dict[int, int] = {}
    for local, remote in pairs:
        minutes = int((remote - local).total_seconds() // 60)
        if minutes % 60 != 0:
            continue
        hours = minutes // 60
        if abs(hours) > 14:
            continue
        votes[hours] = votes.get(hours, 0) + 1
    if not votes:
        return 0
    return max(votes, key=lambda hours: (votes[hours], -abs(hours)))


def _near(remote: float, target: float) -> bool:
    if target <= 0:
        return abs(remote) < 0.001
    return abs(remote - target) <= max(1.0, abs(target) * 0.02)


def duration_scale(samples: list[tuple[float, int]], minutes_per_day: int) -> str:
    """``minutes`` or ``days``, from values Planner already stored. Empty when neither fits."""
    day = minutes_per_day if minutes_per_day > 0 else _DAY
    minutes_votes = 0
    day_votes = 0
    for remote, local_minutes in samples:
        if local_minutes <= 0:
            continue
        if _near(remote, float(local_minutes)):
            minutes_votes += 1
        if _near(remote, local_minutes / day):
            day_votes += 1
    if minutes_votes == 0 and day_votes == 0:
        return ""
    if minutes_votes >= day_votes:
        return "minutes"
    return "days"


def duration_value(local_minutes: int, scale: str, minutes_per_day: int) -> int | float | None:
    if scale == "minutes":
        return int(local_minutes)
    if scale == "days":
        day = minutes_per_day if minutes_per_day > 0 else _DAY
        return round(local_minutes / day, 4)
    return None


def local_minutes(task, minutes_per_day: int) -> int:
    """Working minutes. A milestone with no duration is one hour, as on a send."""
    day = minutes_per_day if minutes_per_day > 0 else _DAY
    if getattr(task, "milestone", False) and float(getattr(task, "duration_days", 0) or 0) <= 0:
        return 60
    return int(round(float(getattr(task, "duration_days", 0) or 0) * day))


def parent_of(tasks: list) -> dict[int, int]:
    """PlanCraft uid of the summary that contains each task, from the outline."""
    parents: dict[int, int] = {}
    stack: list[tuple[int, int]] = []
    for task in tasks:
        uid = int(getattr(task, "uid", 0) or 0)
        if uid <= 0:
            continue
        outline = int(getattr(task, "outline_level", 1) or 1)
        while stack and stack[-1][0] >= outline:
            stack.pop()
        if stack:
            parents[uid] = stack[-1][1]
        stack.append((outline, uid))
    return parents


def task_record(task, parents: dict[int, int], minutes_per_day: int) -> dict:
    uid = int(getattr(task, "uid", 0) or 0)
    start = getattr(task, "start", None)
    return {
        "uid": uid,
        "planner_id": str(getattr(task, "planner_task_id", "") or "").strip(),
        "name": collapsed(getattr(task, "name", "")),
        "summary": bool(getattr(task, "summary", False)),
        "milestone": bool(getattr(task, "milestone", False)),
        "start": start if isinstance(start, datetime) else None,
        "minutes": local_minutes(task, minutes_per_day),
        "percent": int(getattr(task, "percent_complete", 0) or 0),
        "notes": notes_text(getattr(task, "notes", "")),
        "outline": int(getattr(task, "outline_level", 1) or 1),
        "parent_uid": parents.get(uid, 0),
        "bucket": canonical_bucket(getattr(task, "bucket", "")),
    }


def remote_task(row: dict) -> dict | None:
    task_id = str(row.get("msdyn_projecttaskid") or "")
    if not _GUID.match(task_id):
        return None
    start = clock_of(row.get("msdyn_start")) or clock_of(row.get("msdyn_scheduledstart"))
    duration = row.get("msdyn_duration")
    if isinstance(duration, bool) or not isinstance(duration, (int, float)):
        duration = None
    progress = row.get("msdyn_progress")
    if isinstance(progress, bool) or not isinstance(progress, (int, float)):
        progress = None
    else:
        progress = float(progress)
        if progress > 1:
            progress = progress / 100.0
        progress = min(1.0, max(0.0, progress))
    outline = row.get("msdyn_outlinelevel")
    if isinstance(outline, bool) or not isinstance(outline, (int, float)):
        outline = None
    else:
        outline = int(outline)
    return {
        "id": task_id,
        "name": collapsed(row.get("msdyn_subject")),
        "summary": row.get("msdyn_summary") is True,
        "milestone": None if "msdyn_ismilestone" not in row else row.get("msdyn_ismilestone") is True,
        "start": start,
        "duration": None if duration is None else float(duration),
        "progress": progress,
        "notes": notes_text(row.get("msdyn_descriptionplaintext")),
        "outline": outline,
        "parent": str(row.get("_msdyn_parenttask_value") or ""),
        "bucket": str(row.get("_msdyn_projectbucket_value") or ""),
        "notes_known": "msdyn_descriptionplaintext" in row,
    }


def _same_start(local: datetime | None, remote: datetime | None, offset_hours: int) -> bool:
    if local is None or remote is None:
        return local is None and remote is None
    return format_start(local, offset_hours) == format_start(remote, 0)


def task_changes(
    local: dict,
    remote: dict,
    scale: str,
    offset_hours: int,
    minutes_per_day: int,
    parent_id: str,
    bucket_id: str,
) -> dict:
    """Fields to send for one task that already exists. Empty when nothing differs."""
    fields: dict = {}
    if local["name"] != remote["name"] and local["name"]:
        fields["msdyn_subject"] = local["name"]
    if remote.get("notes_known") and local["notes"] != remote["notes"]:
        fields["msdyn_descriptionplaintext"] = local["notes"]
    if remote["outline"] is not None and local["outline"] != remote["outline"]:
        fields["msdyn_outlinelevel"] = local["outline"]
    remote_parent = str(remote["parent"] or "")
    if parent_id and parent_id.casefold() != remote_parent.casefold():
        fields["msdyn_parenttask@odata.bind"] = f"/msdyn_projecttasks({parent_id})"
    elif not local["parent_uid"] and remote_parent and _GUID.match(remote_parent):
        fields["msdyn_parenttask"] = None
    if bucket_id and bucket_id.casefold() != str(remote["bucket"] or "").casefold():
        fields["msdyn_projectbucket@odata.bind"] = f"/msdyn_projectbuckets({bucket_id})"
    if local["summary"]:
        return fields
    if local["start"] is not None and not _same_start(local["start"], remote["start"], offset_hours):
        fields["msdyn_start"] = format_start(local["start"], offset_hours)
    written = duration_value(local["minutes"], scale, minutes_per_day)
    if written is not None and remote["duration"] is not None and not _near(float(remote["duration"]), float(written)):
        fields["msdyn_duration"] = written
    if remote["progress"] is not None:
        fraction = min(1.0, max(0.0, local["percent"] / 100.0))
        if abs(fraction - float(remote["progress"])) >= 0.005:
            fields["msdyn_progress"] = round(fraction, 4)
    return fields


def create_fields(
    local: dict,
    scale: str,
    offset_hours: int,
    minutes_per_day: int,
    parent_id: str,
    bucket_id: str,
    project_id: str,
) -> dict:
    """Fields for a task Planner does not have yet. Everything known is new."""
    fields: dict = {
        "@odata.type": "Microsoft.Dynamics.CRM.msdyn_projecttask",
        "msdyn_project@odata.bind": f"/msdyn_projects({project_id})",
        "msdyn_subject": local["name"] or "(no name)",
        "msdyn_outlinelevel": local["outline"],
    }
    if local["notes"]:
        fields["msdyn_descriptionplaintext"] = local["notes"]
    if parent_id:
        fields["msdyn_parenttask@odata.bind"] = f"/msdyn_projecttasks({parent_id})"
    if bucket_id:
        fields["msdyn_projectbucket@odata.bind"] = f"/msdyn_projectbuckets({bucket_id})"
    if local["summary"]:
        return fields
    if local["start"] is not None:
        fields["msdyn_start"] = format_start(local["start"], offset_hours)
    written = duration_value(local["minutes"], scale, minutes_per_day)
    if written is not None:
        fields["msdyn_duration"] = written
    fields["msdyn_progress"] = round(min(1.0, max(0.0, local["percent"] / 100.0)), 4)
    return fields


def change_label(fields: dict) -> str:
    labels = []
    seen: set[str] = set()
    for key, label in _LABELS:
        if key in fields and label not in seen:
            seen.add(label)
            labels.append(label)
    return ", ".join(labels)


def collect_links(tasks: list, id_of: dict[int, str], dependency_rows: list) -> tuple[list[str], list[tuple[str, str, int]]]:
    """Links to delete and links to create, once every task id is known."""
    local_links = []
    for task in tasks:
        succ = id_of.get(int(getattr(task, "uid", 0) or 0), "")
        if not succ:
            continue
        for link in getattr(task, "links", []) or []:
            pred = id_of.get(int(getattr(link, "pred_uid", 0) or 0), "")
            if not pred or pred.casefold() == succ.casefold():
                continue
            kind = _LINK.get(str(getattr(link, "type", "") or ""), 1)
            local_links.append((pred, succ, kind))
    remote_links = []
    for row in dependency_rows:
        if not isinstance(row, dict):
            continue
        dep = str(row.get("msdyn_projecttaskdependencyid") or "")
        pred = str(row.get("_msdyn_predecessortask_value") or "")
        succ = str(row.get("_msdyn_successortask_value") or "")
        kind = row.get("msdyn_projecttaskdependencylinktype")
        if not (_GUID.match(dep) and _GUID.match(pred) and _GUID.match(succ) and isinstance(kind, int) and not isinstance(kind, bool)):
            continue
        remote_links.append((pred, succ, kind, dep))
    return link_changes(local_links, remote_links)


def link_key(pred: str, succ: str, kind: int) -> tuple[str, str, int]:
    return (pred.casefold(), succ.casefold(), kind)


def link_changes(
    local_links: list[tuple[str, str, int]],
    remote_links: list[tuple[str, str, int, str]],
) -> tuple[list[str], list[tuple[str, str, int]]]:
    """Dependency ids to delete, and links to create. An unchanged link is in neither."""
    have = {link_key(pred, succ, kind): dep for pred, succ, kind, dep in remote_links}
    want = {link_key(pred, succ, kind) for pred, succ, kind in local_links}
    remove = [dep for key, dep in have.items() if key not in want and _GUID.match(dep)]
    create = [(pred, succ, kind) for pred, succ, kind in local_links if link_key(pred, succ, kind) not in have]
    return remove, create


def _rows(org: str, token: str, project_id: str, collection: str, selects: tuple[str, ...]) -> list:
    last = ""
    for select in selects:
        query = quote(f"_msdyn_project_value eq {project_id}")
        url = f"{org}/api/data/v9.2/{collection}?$select={select}&$filter={query}"
        try:
            return _pages(org, token, url)
        except MppFillError as exc:
            last = str(exc)
    raise MppFillError(last or "Planner did not return the rows")


def _by_id(rows: list[dict]) -> dict[str, dict]:
    found: dict[str, dict] = {}
    for row in rows:
        parsed = remote_task(row)
        if parsed:
            found[parsed["id"].casefold()] = parsed
    return found


def _bucket_ids(rows: list) -> dict[str, str]:
    return pair_buckets(rows)


def plan_diff(
    tasks: list,
    minutes_per_day: int,
    remote_rows: list,
    bucket_rows: list,
    dependency_rows: list,
) -> dict:
    """The operation lists. Nothing here is sent until `update_project` posts it."""
    parents = parent_of(tasks)
    local = [task_record(task, parents, minutes_per_day) for task in tasks if int(getattr(task, "uid", 0) or 0) > 0]
    by_uid = {item["uid"]: item for item in local}
    remote = _by_id(remote_rows)
    buckets = _bucket_ids(bucket_rows)
    samples: list[tuple[float, int]] = []
    clocks: list[tuple[datetime, datetime]] = []
    for item in local:
        row = remote.get(item["planner_id"].casefold()) if _GUID.match(item["planner_id"]) else None
        if not row or item["summary"]:
            continue
        if row["duration"] is not None and item["minutes"] > 0:
            samples.append((float(row["duration"]), int(item["minutes"])))
        if item["start"] is not None and row["start"] is not None:
            clocks.append((item["start"], row["start"]))
    scale = duration_scale(samples, minutes_per_day)
    offset = clock_offset(clocks)
    updates = []
    creates = []
    milestones = []
    missing = []
    unchanged = 0
    id_of: dict[int, str] = {}
    for item in local:
        if _GUID.match(item["planner_id"]):
            id_of[item["uid"]] = item["planner_id"]
    for item in local:
        parent_id = id_of.get(item["parent_uid"], "")
        bucket_id = buckets.get(item["bucket"], "") if item["bucket"] else ""
        if not _GUID.match(item["planner_id"]):
            fields = create_fields(item, scale, offset, minutes_per_day, parent_id, bucket_id, "")
            creates.append((item, fields))
            continue
        row = remote.get(item["planner_id"].casefold())
        if row is None:
            missing.append(item)
            continue
        item["remote_parent"] = row["parent"]
        fields = task_changes(item, row, scale, offset, minutes_per_day, parent_id, bucket_id)
        if fields:
            updates.append((item, fields))
        else:
            unchanged += 1
        if not item["summary"] and row["milestone"] is not None and row["milestone"] != item["milestone"]:
            milestones.append((item["planner_id"], item["milestone"]))
    remove, create_links = collect_links(tasks, id_of, dependency_rows)
    return {
        "scale": scale,
        "offset": offset,
        "updates": updates,
        "creates": creates,
        "milestones": milestones,
        "missing": missing,
        "unchanged": unchanged,
        "remove_links": remove,
        "create_links": create_links,
        "id_of": id_of,
        "by_uid": by_uid,
    }


def update_project(tasks: list, minutes_per_day: int, org: str, project_id: str) -> None:
    """Read the linked project and post only the tasks, fields and links that differ."""
    org = _org(org)
    project_id = _guid(project_id, "project")
    token = _token(org)
    remote_rows = _rows(org, token, project_id, "msdyn_projecttasks", _TASK_SELECTS)
    bucket_rows = _rows(
        org,
        token,
        project_id,
        "msdyn_projectbuckets",
        ("msdyn_projectbucketid,msdyn_name",),
    )
    try:
        dependency_rows = _rows(
            org,
            token,
            project_id,
            "msdyn_projecttaskdependencies",
            ("msdyn_projecttaskdependencyid,_msdyn_predecessortask_value,_msdyn_successortask_value,msdyn_projecttaskdependencylinktype",),
        )
    except MppFillError:
        dependency_rows = []
        print("- links were left unchanged; Planner did not return them")
    diff = plan_diff(tasks, minutes_per_day, remote_rows, bucket_rows, dependency_rows)
    pending = [item for item, _fields in diff["updates"] if not item["summary"] and item["minutes"] > 0]
    if not diff["scale"] and pending:
        print("- duration was left unchanged; Planner's duration unit could not be read")
    for item in diff["missing"]:
        name = item["name"] or "(no name)"
        print(f"- {name[:80]}: that task is not on this Planner project")
    created = _create_tasks(org, token, project_id, diff)
    _attach_new_parents(diff)
    diff["remove_links"], diff["create_links"] = collect_links(tasks, diff["id_of"], dependency_rows)
    for item, fields in diff["updates"]:
        label = change_label(fields)
        if not label:
            continue
        name = item["name"] or "(no name)"
        print(f"CHANGE {item['uid']} {label} | {name[:80]}")
    live = [(item, fields) for item, fields in diff["updates"] if fields]
    _update_tasks(org, token, project_id, live)
    _update_milestones(org, token, project_id, diff["milestones"])
    if diff["create_links"] or diff["remove_links"]:
        _replace_links(org, token, project_id, diff["remove_links"], diff["create_links"])
        print(f"Links: {len(diff['create_links'])} added, {len(diff['remove_links'])} removed.")
    changed = len(live) + created
    print(f"UNCHANGED {diff['unchanged']}")
    print(f"Updated {changed} tasks.")


def _create_tasks(org: str, token: str, project_id: str, diff: dict) -> int:
    creates = sorted(diff["creates"], key=lambda item: (item[0]["outline"], item[0]["uid"]))
    if not creates:
        return 0
    id_of: dict[int, str] = dict(diff["id_of"])
    entities = []
    linked: list[tuple[int, str]] = []
    for item, fields in creates:
        parent_uid = item["parent_uid"]
        parent_id = id_of.get(parent_uid, "")
        if parent_id:
            fields["msdyn_parenttask@odata.bind"] = f"/msdyn_projecttasks({parent_id})"
        fields["msdyn_project@odata.bind"] = f"/msdyn_projects({project_id})"
        task_id = str(uuid.uuid4())
        fields["msdyn_projecttaskid"] = task_id
        fields["@odata.type"] = "Microsoft.Dynamics.CRM.msdyn_projecttask"
        id_of[item["uid"]] = task_id
        diff["id_of"][item["uid"]] = task_id
        linked.append((item["uid"], task_id))
        entities.append(fields)
        name = item["name"] or "(no name)"
        print(f"CHANGE {item['uid']} new | {name[:80]}")
    _post(org, token, project_id, "msdyn_PssCreateV1", [{"Entity": entity, "OperationSetId": ""} for entity in entities], "Tasks added from the plan")
    for uid, task_id in linked:
        print(f"LINKED {uid} {task_id}")
    return len(linked)


def _attach_new_parents(diff: dict) -> None:
    """A parent created in this update was not known when the child's fields were compared."""
    id_of = diff["id_of"]
    for item, fields in diff["updates"]:
        parent_id = id_of.get(item["parent_uid"], "")
        remote_parent = str(item.get("remote_parent") or "")
        if parent_id and parent_id.casefold() != remote_parent.casefold():
            fields.pop("msdyn_parenttask", None)
            fields["msdyn_parenttask@odata.bind"] = f"/msdyn_projecttasks({parent_id})"


def _update_tasks(org: str, token: str, project_id: str, updates: list) -> None:
    bodies = []
    for item, fields in updates:
        entity = {
            "@odata.type": "Microsoft.Dynamics.CRM.msdyn_projecttask",
            "msdyn_projecttaskid": item["planner_id"],
        }
        entity.update(fields)
        bodies.append({"Entity": entity, "OperationSetId": ""})
    _post(org, token, project_id, "msdyn_PssUpdateV1", bodies, "Changed tasks from the plan")


def _update_milestones(org: str, token: str, project_id: str, marks: list[tuple[str, bool]]) -> None:
    if not marks:
        return
    bodies = []
    for task_id, milestone in marks:
        bodies.append(
            {
                "Entity": {
                    "@odata.type": "Microsoft.Dynamics.CRM.msdyn_projecttask",
                    "msdyn_projecttaskid": task_id,
                    "msdyn_ismilestone": milestone,
                },
                "OperationSetId": "",
            }
        )
    try:
        _post(org, token, project_id, "msdyn_PssUpdateV1", bodies, "Milestone flag from the plan")
    except MppFillError:
        print("- the milestone flag was left as Planner stored it")


def _replace_links(org: str, token: str, project_id: str, remove: list[str], create: list[tuple[str, str, int]]) -> None:
    deletions = [
        {
            "EntityLogicalName": "msdyn_projecttaskdependency",
            "RecordId": dep,
            "OperationSetId": "",
        }
        for dep in remove
    ]
    _post(org, token, project_id, "msdyn_PssDeleteV1", deletions, "Links removed from the plan")
    additions = []
    for pred, succ, kind in create:
        additions.append(
            {
                "Entity": {
                    "@odata.type": "Microsoft.Dynamics.CRM.msdyn_projecttaskdependency",
                    "msdyn_projecttaskdependencyid": str(uuid.uuid4()),
                    "msdyn_projecttaskdependencylinktype": kind,
                    "msdyn_Project@odata.bind": f"/msdyn_projects({project_id})",
                    "msdyn_PredecessorTask@odata.bind": f"/msdyn_projecttasks({pred})",
                    "msdyn_SuccessorTask@odata.bind": f"/msdyn_projecttasks({succ})",
                },
                "OperationSetId": "",
            }
        )
    _post(org, token, project_id, "msdyn_PssCreateV1", additions, "Links added from the plan")


def _post(org: str, token: str, project_id: str, action: str, bodies: list[dict], description: str) -> None:
    if not bodies:
        return
    for batch in _chunks(bodies, 200):
        operation = _open_operation_set(org, token, project_id, description)
        if not operation:
            raise MppFillError("Planner did not open an operation set")
        accepted = True
        detail = b""
        for body in batch:
            payload = dict(body)
            payload["OperationSetId"] = operation
            status, response = _call(
                "POST",
                f"{org}/api/data/v9.2/{action}",
                token,
                json.dumps(payload).encode("utf-8"),
                {"Content-Type": "application/json"},
            )
            if status not in (200, 204):
                accepted = False
                detail = response
                break
        if not accepted or not _execute_operation_set(org, token, operation):
            _abandon_operation_set(org, token, operation)
            if not accepted:
                raise MppFillError(_http_error(status, detail))
            raise MppFillError("Planner did not accept the update")
