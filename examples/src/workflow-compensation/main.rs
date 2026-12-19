use std::time::Duration;

use dapr::workflow::{
    ActivityContext, ActivityOptions, FetchOptions, RegistryExt, Result, RetryPolicy,
    ScheduleOptions, WorkflowClient, WorkflowContext, WorkflowContextExt, WorkflowError,
};

const BOOK_TRIP_WORKFLOW: &str = "BookTripWorkflow";
const BOOK_FLIGHT: &str = "BookFlight";
const BOOK_HOTEL: &str = "BookHotel";
const BOOK_CAR: &str = "BookCar";
const CANCEL_FLIGHT: &str = "CancelFlight";
const CANCEL_HOTEL: &str = "CancelHotel";
const CANCEL_CAR: &str = "CancelCar";

async fn book_trip_workflow(ctx: WorkflowContext) -> Result<Option<String>> {
    // Each successful booking records the activity that undoes it.
    let mut compensations = Vec::new();

    let error = match book_trip(&ctx, &mut compensations).await {
        Ok(result) => return Ok(Some(serde_json::to_string(&result)?)),
        Err(error) => error,
    };

    if !ctx.is_replaying() {
        println!("Activity failed: {error}");
        println!("Running compensations: {compensations:?}");
    }

    let retry_policy = RetryPolicy::new(3, Duration::from_secs(1));
    for compensation in compensations.into_iter().rev() {
        let result = ctx
            .call_activity_with_options_typed::<String>(
                compensation,
                ActivityOptions::new().with_retry_policy(retry_policy.clone()),
            )
            .await;
        if !ctx.is_replaying() {
            match result {
                Ok(result) => println!("{compensation} completed: {result}"),
                Err(error) => println!("{compensation} failed: {error}"),
            }
        }
    }

    Ok(Some(serde_json::to_string(
        "Workflow failed, compensation applied",
    )?))
}

async fn book_trip(ctx: &WorkflowContext, compensations: &mut Vec<&str>) -> Result<String> {
    let flight: String = ctx.call_activity_typed(BOOK_FLIGHT, ()).await?;
    compensations.push(CANCEL_FLIGHT);

    let hotel: String = ctx.call_activity_typed(BOOK_HOTEL, ()).await?;
    compensations.push(CANCEL_HOTEL);

    let car: String = ctx.call_activity_typed(BOOK_CAR, ()).await?;
    compensations.push(CANCEL_CAR);

    Ok(format!("{flight}, {hotel}, {car}"))
}

async fn book_flight(_ctx: ActivityContext, _input: Option<String>) -> Result<Option<String>> {
    println!("Booking flight");
    Ok(Some(serde_json::to_string("Flight booked")?))
}

async fn book_hotel(_ctx: ActivityContext, _input: Option<String>) -> Result<Option<String>> {
    println!("Booking hotel");
    Ok(Some(serde_json::to_string("Hotel booked")?))
}

async fn book_car(_ctx: ActivityContext, _input: Option<String>) -> Result<Option<String>> {
    println!("Booking car");
    Err(WorkflowError::Other("Failed to book car".to_string()))
}

async fn cancel_flight(_ctx: ActivityContext, _input: Option<String>) -> Result<Option<String>> {
    println!("Cancelling flight");
    Ok(Some(serde_json::to_string("Flight cancelled")?))
}

async fn cancel_hotel(_ctx: ActivityContext, _input: Option<String>) -> Result<Option<String>> {
    println!("Cancelling hotel");
    Ok(Some(serde_json::to_string("Hotel cancelled")?))
}

async fn cancel_car(_ctx: ActivityContext, _input: Option<String>) -> Result<Option<String>> {
    println!("Cancelling car");
    Ok(Some(serde_json::to_string("Car cancelled")?))
}

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::init();

    let mut client = WorkflowClient::new().await?;
    client
        .registry_mut()
        .add_workflow(BOOK_TRIP_WORKFLOW, book_trip_workflow);
    client.registry_mut().add_activity(BOOK_FLIGHT, book_flight);
    client.registry_mut().add_activity(BOOK_HOTEL, book_hotel);
    client.registry_mut().add_activity(BOOK_CAR, book_car);
    client
        .registry_mut()
        .add_activity(CANCEL_FLIGHT, cancel_flight);
    client
        .registry_mut()
        .add_activity(CANCEL_HOTEL, cancel_hotel);
    client.registry_mut().add_activity(CANCEL_CAR, cancel_car);
    println!("Workflow(s) and activities registered.");
    println!("Worker initialized");

    let worker = client.start_worker().await?;

    let id = client
        .schedule_workflow(BOOK_TRIP_WORKFLOW, ScheduleOptions::new())
        .await?;

    let metadata = client
        .wait_for_workflow_completion_with_options(
            &id,
            FetchOptions::new().with_fetch_payloads(true),
            None,
        )
        .await?;
    metadata.raise_if_failed()?;
    println!("workflow status: {:?}", metadata.runtime_status);
    println!(
        "workflow output: {}",
        metadata.serialized_output.unwrap_or_default()
    );

    client.terminate_workflow(&id).await?;
    println!("workflow terminated");

    client.purge_workflow_state(&id).await?;
    println!("workflow purged");

    worker.shutdown().await?;

    Ok(())
}
