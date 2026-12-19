# Dapr Compensation Workflow Example with rust-sdk

This example books a trip with three activities: `BookFlight`, `BookHotel` and
`BookCar`. After each booking succeeds, the workflow records the activity that
undoes it. `BookCar` always fails, so the workflow runs the recorded
compensations in reverse order: `CancelHotel`, then `CancelFlight`.

## Step

### Prepare

- Dapr installed
- Redis running locally on port 6379

### Run Workflow

<!-- STEP
name: Run Workflow
output_match_mode: substring
expected_stdout_lines:
  - 'Workflow(s) and activities registered.'
  - 'Booking flight'
  - 'Booking hotel'
  - 'Booking car'
  - 'Activity failed: Task failed: Failed to book car'
  - 'Running compensations: ["CancelFlight", "CancelHotel"]'
  - 'Cancelling hotel'
  - 'CancelHotel completed: Hotel cancelled'
  - 'Cancelling flight'
  - 'CancelFlight completed: Flight cancelled'
  - 'workflow status: Completed'
  - 'workflow output: "Workflow failed, compensation applied"'
  - 'workflow terminated'
  - 'workflow purged'

background: true
sleep: 30
timeout_seconds: 60
-->

```bash
dapr run --app-id workflow-compensation \
         --dapr-grpc-port 50001 \
         --log-level debug \
         --resources-path ./config \
         -- cargo run -p examples --example workflow-compensation
```

<!-- END_STEP -->

## Result

```
Workflow(s) and activities registered.
Booking flight
Booking hotel
Booking car
Activity failed: Task failed: Failed to book car
Running compensations: ["CancelFlight", "CancelHotel"]
Cancelling hotel
CancelHotel completed: Hotel cancelled
Cancelling flight
CancelFlight completed: Flight cancelled
workflow status: Completed
workflow output: "Workflow failed, compensation applied"
workflow terminated
workflow purged
```
