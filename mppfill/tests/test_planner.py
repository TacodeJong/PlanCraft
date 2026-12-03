"""Planner import request building. No network."""

from __future__ import annotations

import unittest
import urllib.request

from datetime import datetime

from pymppwriter import Task

from types import SimpleNamespace

from mppfill.errors import MppFillError
from mppfill.map import apply_planner_profile
from mppfill.mspdi import load_bytes
from mppfill.planner_update import plan_diff, task_changes
from mppfill.planner import (
    bucket_entity,
    bucket_request,
    bucket_updates,
    canonical_bucket,
    check_lines,
    failure_message,
    pair_buckets,
    parse_import,
    progress_entity,
    project_choices,
    project_url,
    projects_query,
    milestone_updates,
    schedule_ready,
    staging_body,
    task_buckets,
    task_choices,
    tenant_from_header,
)


class PlannerRequestTest(unittest.TestCase):
    def test_staging_row_binds_the_lookups(self) -> None:
        body = staging_body(
            "PLANNER-cyclus",
            "d97b51d0-c54e-ed11-bba2-000d3abb10e5",
            "e15448ef-21c3-f111-aaaf-00224886f516",
        )
        self.assertEqual(body["msdyn_projectname"], "PLANNER-cyclus")
        self.assertEqual(body["msdyn_projectschedulemode"], 192350001)
        self.assertTrue(body["msdyn_importtonewproject"])
        self.assertIn("msdyn_projectWorkHourTemplate@odata.bind", body)
        self.assertNotIn("_msdyn_projectworkhourtemplate_value", body)
        self.assertTrue(body["msdyn_Projectmanager@odata.bind"].endswith("e15448ef-21c3-f111-aaaf-00224886f516)"))

    def test_import_result_reads_the_project_and_the_warnings(self) -> None:
        project, status, warnings = parse_import(
            {
                "ProjectId": "e87728c4-67b3-43ea-8d10-7b4c7b67cd42",
                "Result": '{"importStatus":201,"importMppWarnings":{"W_IMPORT_RESOURCE_NOTSUPPORTED":79}}',
            }
        )
        self.assertEqual(project, "e87728c4-67b3-43ea-8d10-7b4c7b67cd42")
        self.assertEqual(status, 201)
        self.assertEqual(warnings["W_IMPORT_RESOURCE_NOTSUPPORTED"], 79)

    def test_sign_in_header_names_the_tenant(self) -> None:
        header = (
            "Bearer authorization_uri=https://login.microsoftonline.com/"
            "c2f7fe95-d06e-4ec1-b007-f790209a8f2e/oauth2/authorize, "
            "resource_id=https://orgc1fde974.crm4.dynamics.com/"
        )
        self.assertEqual(tenant_from_header(header), "c2f7fe95-d06e-4ec1-b007-f790209a8f2e")
        self.assertEqual(tenant_from_header(""), "")

    def test_the_planner_profile_pins_leaf_starts_and_drops_the_rest(self) -> None:
        start = datetime(2027, 1, 4, 8, 0)
        finish = datetime(2027, 1, 13, 17, 0)
        summary = Task(uid=1, name="Controles", start=start, finish=finish, outline_level=1)
        leaf = Task(
            uid=2,
            name="Afsluiting",
            start=start,
            finish=finish,
            outline_level=2,
            parent_uid=1,
            constraint="FNET",
            constraint_date=finish,
            deadline=finish,
            manual=True,
        )
        milestone = Task(
            uid=3,
            name="Gate",
            start=start,
            finish=finish,
            duration_days=0,
            outline_level=2,
            parent_uid=1,
            constraint="MSO",
            constraint_date=start,
        )
        point = Task(
            uid=4,
            name="Point",
            start=start,
            finish=start,
            duration_days=0,
            outline_level=2,
            parent_uid=1,
        )
        notes = apply_planner_profile([summary, leaf, milestone, point])
        self.assertIsNone(summary.constraint)
        self.assertEqual(summary.duration_days, 1.0)
        self.assertEqual(leaf.constraint, "SNET")
        self.assertEqual(leaf.constraint_date, start)
        self.assertIsNone(leaf.deadline)
        self.assertFalse(leaf.manual)
        self.assertEqual(milestone.duration_days, 0.125)
        self.assertEqual(milestone.duration_units, "m")
        self.assertEqual(milestone.finish, datetime(2027, 1, 4, 9, 0))
        self.assertEqual(point.duration_days, 0.125)
        self.assertEqual(point.duration_units, "m")
        self.assertEqual(point.finish, datetime(2027, 1, 4, 9, 0))
        self.assertEqual(leaf.duration_units, "d")
        self.assertTrue(any("start-no-earlier-than" in note for note in notes))
        self.assertTrue(any("deadlines" in note for note in notes))
        self.assertTrue(any("minutes" in note for note in notes))

    def test_the_project_list_url_encodes_the_space_in_the_sort(self) -> None:
        url = projects_query("https://org.crm4.dynamics.com")
        urllib.request.Request(url, method="GET")
        self.assertIn("$orderby=createdon%20desc", url)
        self.assertNotIn(" ", url)

    def test_a_project_list_keeps_the_id_the_time_and_the_name(self) -> None:
        choices = project_choices(
            {
                "value": [
                    {
                        "msdyn_projectid": "2e7344c2-ad5b-4581-8143-b9b1a4436d0c",
                        "msdyn_subject": "PLANNER-cyclus",
                        "createdon": "2026-12-02T10:41:22Z",
                    },
                    {"msdyn_projectid": "not-a-guid", "msdyn_subject": "Skip"},
                ]
            }
        )
        self.assertEqual(choices, [("2e7344c2-ad5b-4581-8143-b9b1a4436d0c", "2026-12-02T10:41:22Z", "PLANNER-cyclus")])
        rows = task_choices(
            {
                "value": [
                    {
                        "msdyn_projecttaskid": "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
                        "msdyn_subject": "Zomeroverleg  AANT",
                        "msdyn_scheduledstart": "2027-05-10T06:00:00Z",
                    }
                ]
            }
        )
        self.assertEqual(rows, [("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa", "2027-05-10", "Zomeroverleg AANT")])

    def test_hours_are_written_as_minutes(self) -> None:
        start = datetime(2027, 5, 10, 8, 0)
        two_hours = Task(uid=1, name="Overleg", start=start, finish=start, duration_days=0.25, duration_units="h")
        one_twenty = Task(uid=2, name="AANT", start=start, finish=start, duration_days=0.25, duration_units="d")
        whole_day = Task(uid=3, name="Dag", start=start, finish=start, duration_days=1, duration_units="d")
        week = Task(uid=4, name="Week", start=start, finish=start, duration_days=5, duration_units="w")
        apply_planner_profile([two_hours, one_twenty, whole_day, week])
        self.assertEqual(two_hours.duration_units, "m")
        self.assertEqual(two_hours.duration_days, 0.25)
        self.assertEqual(one_twenty.duration_units, "m")
        self.assertEqual(one_twenty.duration_days, 0.25)
        self.assertEqual(whole_day.duration_units, "d")
        self.assertEqual(week.duration_units, "w")

    def test_the_date_check_prints_the_documented_tasks(self) -> None:
        lines = check_lines(
            [
                {
                    "msdyn_subject": "Afsluiting van de administratie",
                    "msdyn_scheduledstart": "2027-01-04T09:00:00Z",
                    "msdyn_scheduledend": "2027-01-13T17:00:00Z",
                },
                {"msdyn_subject": "Something else", "msdyn_scheduledstart": "2026-10-15T08:00:00Z"},
            ]
        )
        self.assertEqual(lines, ["Afsluiting van de administratie: 2027-01-04T09:00:00Z – 2027-01-13T17:00:00Z"])

    def test_the_project_link_opens_the_power_app_record(self) -> None:
        link = project_url(
            "https://orgc1fde974.crm4.dynamics.com",
            "d5cbeb07-c54e-ed11-bba1-000d3abda444",
            "e4804c3a-1e3f-41ca-8a25-62c007f713e1",
        )
        self.assertIn("pagetype=entityrecord", link)
        self.assertIn("etn=msdyn_project", link)
        self.assertIn("id=e4804c3a-1e3f-41ca-8a25-62c007f713e1", link)
        self.assertIn("extraqs=TabToFocus%3DPexWebTab", link)

    def test_an_unfinished_milestone_is_not_left_at_100_percent(self) -> None:
        marks = [("Gate", 0), ("Done gate", 100), ("Gate", 0)]
        rows = [
            {
                "msdyn_projecttaskid": "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
                "msdyn_subject": "Work item",
                "msdyn_ismilestone": False,
                "msdyn_duration": 2,
                "msdyn_progress": 0,
            },
            {
                "msdyn_projecttaskid": "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb",
                "msdyn_subject": "Gate",
                "msdyn_ismilestone": True,
                "msdyn_progress": 1,
            },
            {
                "msdyn_projecttaskid": "cccccccc-cccc-cccc-cccc-cccccccccccc",
                "msdyn_subject": "Done gate",
                "msdyn_ismilestone": True,
                "msdyn_progress": 1,
            },
            {
                "msdyn_projecttaskid": "dddddddd-dddd-dddd-dddd-dddddddddddd",
                "msdyn_subject": "  gate ",
                "msdyn_ismilestone": True,
                "msdyn_progress": 0,
            },
        ]
        self.assertEqual(
            milestone_updates(marks, rows),
            [("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb", 0.0)],
        )
        rows.insert(
            1,
            {
                "msdyn_projecttaskid": "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee",
                "msdyn_subject": "Gate",
                "msdyn_summary": True,
                "msdyn_duration": 0,
                "msdyn_progress": 1,
            },
        )
        self.assertEqual(
            milestone_updates(marks, rows),
            [("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb", 0.0)],
        )
        self.assertEqual(progress_entity("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb", 0.0)["msdyn_progress"], 0.0)
        self.assertEqual(progress_entity("cccccccc-cccc-cccc-cccc-cccccccccccc", 1.0)["msdyn_progress"], 1.0)

    def test_the_schedule_is_not_ready_until_the_finish_is_filled(self) -> None:
        self.assertFalse(schedule_ready(""))
        self.assertTrue(schedule_ready("2027-12-15T17:00:00Z"))

    def test_a_failed_import_reports_planners_message(self) -> None:
        text = failure_message({"Result": '{"code":"-1","message":"Failed to import a project.","innerError":null}'})
        self.assertEqual(text, "Failed to import a project.")

    def test_a_broken_import_result_is_refused(self) -> None:
        with self.assertRaises(MppFillError):
            parse_import({"ProjectId": "x", "Result": "not-json"})

    def test_board_buckets_are_read_from_the_xml_and_paired_without_a_network(self) -> None:
        self.assertEqual(canonical_bucket("  NEXT   UP "), "Next up")
        self.assertEqual(canonical_bucket("Gereed"), "Done")
        xml = b"""<Project><Tasks>
            <Task><UID>0</UID><ID>0</ID><Name>Plan</Name><OutlineLevel>0</OutlineLevel>
            <PlannerBucket>Done</PlannerBucket></Task>
            <Task><UID>1</UID><ID>1</ID><Name>Stay</Name><OutlineLevel>1</OutlineLevel>
            <PlannerBucket>Not Started</PlannerBucket></Task>
            <Task><UID>2</UID><ID>2</ID><Name>Soon</Name><OutlineLevel>1</OutlineLevel>
            <PlannerBucket>next up</PlannerBucket>
            <PlannerTaskId>aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa</PlannerTaskId></Task>
            <Task><UID>3</UID><ID>3</ID><Name>Held</Name><OutlineLevel>1</OutlineLevel>
            <PlannerBucketGap>Review</PlannerBucketGap></Task>
            <Task><UID>4</UID><ID>4</ID><Name>Also</Name><OutlineLevel>1</OutlineLevel>
            <PlannerBucketGap>  Review  </PlannerBucketGap></Task>
            </Tasks></Project>"""
        marks, gaps = task_buckets(load_bytes(xml).tasks)
        self.assertEqual(
            marks,
            [
                ("Stay", "Not Started", ""),
                ("Soon", "Next up", "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"),
            ],
        )
        self.assertEqual(gaps, ["Review: that board column has no Planner bucket"])
        buckets = pair_buckets(
            [
                {"msdyn_projectbucketid": "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb", "msdyn_name": " next UP "},
                {"msdyn_projectbucketid": "cccccccc-cccc-cccc-cccc-cccccccccccc", "msdyn_name": "Next up"},
                {"msdyn_projectbucketid": "not-a-guid", "msdyn_name": "Done"},
                {"msdyn_projectbucketid": "dddddddd-dddd-dddd-dddd-dddddddddddd", "msdyn_name": "Bucket 1"},
                {"msdyn_projectbucketid": "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee", "msdyn_name": "Not Started"},
            ]
        )
        self.assertEqual(
            buckets,
            {
                "Next up": "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb",
                "Not Started": "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee",
            },
        )
        rows = [
            {"msdyn_projecttaskid": "11111111-1111-1111-1111-111111111111", "msdyn_subject": "Gate"},
            {"msdyn_projecttaskid": "22222222-2222-2222-2222-222222222222", "msdyn_subject": " gate "},
            {"msdyn_projecttaskid": "33333333-3333-3333-3333-333333333333", "msdyn_subject": "Other"},
        ]
        # Ids from another project are not in these rows, so the names pair in order.
        updates, notes = bucket_updates(
            [("Gate", "Done", "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"), ("Gate", "Next up", "")],
            rows,
            {"Done": "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee", "Next up": "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb"},
        )
        self.assertEqual(notes, [])
        self.assertEqual(
            updates,
            [
                ("11111111-1111-1111-1111-111111111111", "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee"),
                ("22222222-2222-2222-2222-222222222222", "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb"),
            ],
        )
        # A finished map whose ids are on this project wins over name order.
        updates, notes = bucket_updates(
            [
                ("Gate", "Next up", "33333333-3333-3333-3333-333333333333"),
                ("Other", "Not Started", "11111111-1111-1111-1111-111111111111"),
            ],
            rows,
            buckets,
        )
        self.assertEqual(notes, [])
        self.assertEqual(
            updates,
            [
                ("33333333-3333-3333-3333-333333333333", "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb"),
                ("11111111-1111-1111-1111-111111111111", "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee"),
            ],
        )
        updates, notes = bucket_updates(
            [("Gate", "In progress", ""), ("Gate", "Not Started", "")],
            rows,
            buckets,
        )
        self.assertEqual(notes, ["In progress: that bucket is not on this project"])
        self.assertEqual(updates, [("22222222-2222-2222-2222-222222222222", "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee")])
        body = bucket_request(
            "11111111-1111-1111-1111-111111111111",
            "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee",
            "ffffffff-ffff-ffff-ffff-ffffffffffff",
        )
        self.assertEqual(body["OperationSetId"], "ffffffff-ffff-ffff-ffff-ffffffffffff")
        self.assertEqual(body["Entity"]["@odata.type"], "Microsoft.Dynamics.CRM.msdyn_projecttask")
        self.assertEqual(
            body["Entity"]["msdyn_projectbucket@odata.bind"],
            "/msdyn_projectbuckets(eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee)",
        )
        self.assertNotIn("access_token", str(body))
        self.assertEqual(bucket_entity("11111111-1111-1111-1111-111111111111", "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee")["msdyn_projecttaskid"], "11111111-1111-1111-1111-111111111111")
        self.assertEqual(task_buckets([SimpleNamespace(uid=0, name="Plan", bucket="Done", bucket_gap="", planner_task_id="")])[0], [])


class PlannerUpdateTest(unittest.TestCase):
    task_id = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"
    other_id = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb"
    bucket_id = "cccccccc-cccc-cccc-cccc-cccccccccccc"
    dep_id = "dddddddd-dddd-dddd-dddd-dddddddddddd"

    def task(self, **over):
        values = dict(
            uid=140,
            name="AGZ — jaarplannen",
            outline_level=4,
            start=datetime(2026, 10, 15, 8, 0),
            duration_days=33.0,
            milestone=False,
            summary=False,
            percent_complete=50,
            notes="Note",
            planner_task_id=self.task_id,
            bucket="In progress",
            links=[],
        )
        values.update(over)
        return SimpleNamespace(**values)

    def remote(self, **over):
        row = {
            "msdyn_projecttaskid": self.task_id,
            "msdyn_subject": "AGZ — jaarplannen",
            "msdyn_start": "2026-10-15T07:00:00Z",
            "msdyn_duration": 15840,
            "msdyn_progress": 0.5,
            "msdyn_descriptionplaintext": "Note",
            "msdyn_outlinelevel": 4,
            "msdyn_summary": False,
            "msdyn_ismilestone": False,
            "_msdyn_parenttask_value": None,
            "_msdyn_projectbucket_value": self.bucket_id,
        }
        row.update(over)
        return row

    def buckets(self):
        return [{"msdyn_projectbucketid": self.bucket_id, "msdyn_name": "In progress"}]

    def test_an_unchanged_task_is_not_sent(self) -> None:
        diff = plan_diff([self.task()], 480, [self.remote()], self.buckets(), [])
        self.assertEqual(diff["updates"], [])
        self.assertEqual(diff["unchanged"], 1)
        self.assertEqual(diff["offset"], -1)
        self.assertEqual(diff["scale"], "minutes")

    def test_only_the_percent_is_sent_when_that_is_what_changed(self) -> None:
        diff = plan_diff([self.task()], 480, [self.remote(msdyn_progress=0)], self.buckets(), [])
        self.assertEqual(len(diff["updates"]), 1)
        self.assertEqual(diff["updates"][0][1], {"msdyn_progress": 0.5})

    def test_the_same_note_with_a_different_line_ending_is_not_sent(self) -> None:
        diff = plan_diff([self.task(notes="Note\r\n")], 480, [self.remote()], self.buckets(), [])
        self.assertEqual(diff["updates"], [])

    def test_a_start_on_another_day_is_sent_in_planners_clock(self) -> None:
        anchor = self.task(uid=10, name="Anchor", planner_task_id=self.other_id, bucket="")
        anchor_row = self.remote(
            msdyn_projecttaskid=self.other_id,
            msdyn_subject="Anchor",
            _msdyn_projectbucket_value=None,
        )
        diff = plan_diff(
            [anchor, self.task()],
            480,
            [anchor_row, self.remote(msdyn_start="2026-10-16T07:00:00Z")],
            self.buckets(),
            [],
        )
        sent = [fields for item, fields in diff["updates"] if item["uid"] == 140]
        self.assertEqual(sent, [{"msdyn_start": "2026-10-15T07:00:00Z"}])

    def test_a_duration_stored_in_days_matches_without_a_write(self) -> None:
        diff = plan_diff([self.task()], 480, [self.remote(msdyn_duration=33)], self.buckets(), [])
        self.assertEqual(diff["scale"], "days")
        self.assertEqual(diff["updates"], [])

    def test_a_summary_percent_is_not_sent(self) -> None:
        diff = plan_diff(
            [self.task(summary=True, percent_complete=0)],
            480,
            [self.remote(msdyn_summary=True, msdyn_progress=0.5, msdyn_duration=1)],
            self.buckets(),
            [],
        )
        self.assertEqual(diff["updates"], [])
        fields = task_changes(
            {
                "name": "Same",
                "notes": "",
                "outline": 1,
                "parent_uid": 0,
                "summary": True,
                "start": datetime(2026, 10, 15, 8, 0),
                "minutes": 100,
                "percent": 10,
            },
            {
                "name": "Same",
                "notes": "",
                "outline": 1,
                "parent": "",
                "bucket": "",
                "start": datetime(2026, 10, 15, 8, 0),
                "duration": 1,
                "progress": 0.9,
                "notes_known": True,
            },
            "minutes",
            0,
            480,
            "",
            "",
        )
        self.assertNotIn("msdyn_progress", fields)
        self.assertNotIn("msdyn_duration", fields)

    def test_an_unchanged_link_stays_and_a_new_one_is_created(self) -> None:
        pred = self.task(uid=10, name="Pred", outline_level=1, planner_task_id=self.other_id, bucket="")
        succ = self.task(links=[SimpleNamespace(pred_uid=10, type="FS")])
        remote_pred = self.remote(
            msdyn_projecttaskid=self.other_id,
            msdyn_subject="Pred",
            msdyn_outlinelevel=1,
            _msdyn_projectbucket_value=None,
        )
        dep = {
            "msdyn_projecttaskdependencyid": self.dep_id,
            "_msdyn_predecessortask_value": self.other_id,
            "_msdyn_successortask_value": self.task_id,
            "msdyn_projecttaskdependencylinktype": 1,
        }
        extra = {
            "msdyn_projecttaskdependencyid": "eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee",
            "_msdyn_predecessortask_value": self.task_id,
            "_msdyn_successortask_value": self.other_id,
            "msdyn_projecttaskdependencylinktype": 1,
        }
        kept = plan_diff([pred, succ], 480, [remote_pred, self.remote()], self.buckets(), [dep])
        self.assertEqual(kept["remove_links"], [])
        self.assertEqual(kept["create_links"], [])
        changed = plan_diff([pred, succ], 480, [remote_pred, self.remote()], self.buckets(), [extra])
        self.assertEqual(changed["remove_links"], ["eeeeeeee-eeee-eeee-eeee-eeeeeeeeeeee"])
        self.assertEqual(changed["create_links"], [(self.other_id, self.task_id, 1)])


if __name__ == "__main__":
    unittest.main()
