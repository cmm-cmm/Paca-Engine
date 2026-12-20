//! A JSON CRUD API on PostgreSQL with Paca Engine.
//!
//!     DATABASE_URL="host=127.0.0.1 user=postgres dbname=postgres" cargo run
//!     curl -X POST localhost:8080/todos -H 'content-type: application/json' -d '{"title":"try paca"}'
//!     curl localhost:8080/todos
//!     curl -X PATCH localhost:8080/todos/1 -H 'content-type: application/json' -d '{"done":true}'
//!     curl -X DELETE localhost:8080/todos/1
//!
//! DATABASE_URL takes tokio-postgres's key=value form (or a postgres://
//! URL). One shared client pipelines the queries; a busy app would use a
//! pool. PACA_LISTEN changes the address (default 127.0.0.1:8080).

use paca::{App, Context, Error, Response, Result, Server, StatusCode};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_postgres::{Client, NoTls, Row};

struct Db(Client);

#[derive(Serialize)]
struct Todo {
    id: i64,
    title: String,
    done: bool,
}

impl From<&Row> for Todo {
    fn from(row: &Row) -> Self {
        Todo {
            id: row.get("id"),
            title: row.get("title"),
            done: row.get("done"),
        }
    }
}

#[derive(Deserialize)]
struct NewTodo {
    title: String,
}

#[derive(Deserialize)]
struct Change {
    title: Option<String>,
    done: Option<bool>,
}

fn db_error(e: tokio_postgres::Error) -> Error {
    Error::internal("database error").with_source(e)
}

fn check_title(title: &str) -> Result<()> {
    if title.trim().is_empty() || title.len() > 200 {
        return Err(Error::bad_request("title must be 1 to 200 characters"));
    }
    Ok(())
}

async fn list(ctx: Context<Arc<Db>>) -> Result<Response> {
    let rows = ctx
        .state()
        .0
        .query("SELECT id, title, done FROM todos ORDER BY id", &[])
        .await
        .map_err(db_error)?;
    let todos: Vec<Todo> = rows.iter().map(Todo::from).collect();
    Ok(Response::json(&todos))
}

async fn create(mut ctx: Context<Arc<Db>>) -> Result<Response> {
    let new: NewTodo = ctx.json().await?;
    check_title(&new.title)?;
    let row = ctx
        .state()
        .0
        .query_one(
            "INSERT INTO todos (title) VALUES ($1) RETURNING id, title, done",
            &[&new.title],
        )
        .await
        .map_err(db_error)?;
    Ok(Response::json(&Todo::from(&row)).status(StatusCode::CREATED))
}

async fn show(ctx: Context<Arc<Db>>) -> Result<Response> {
    let id: i64 = ctx.param_as("id")?;
    let row = ctx
        .state()
        .0
        .query_opt("SELECT id, title, done FROM todos WHERE id = $1", &[&id])
        .await
        .map_err(db_error)?
        .ok_or_else(|| Error::not_found("no such todo"))?;
    Ok(Response::json(&Todo::from(&row)))
}

async fn update(mut ctx: Context<Arc<Db>>) -> Result<Response> {
    let id: i64 = ctx.param_as("id")?;
    let change: Change = ctx.json().await?;
    if let Some(title) = &change.title {
        check_title(title)?;
    }
    let row = ctx
        .state()
        .0
        .query_opt(
            "UPDATE todos SET title = COALESCE($2, title), done = COALESCE($3, done) \
             WHERE id = $1 RETURNING id, title, done",
            &[&id, &change.title, &change.done],
        )
        .await
        .map_err(db_error)?
        .ok_or_else(|| Error::not_found("no such todo"))?;
    Ok(Response::json(&Todo::from(&row)))
}

async fn remove(ctx: Context<Arc<Db>>) -> Result<Response> {
    let id: i64 = ctx.param_as("id")?;
    let deleted = ctx
        .state()
        .0
        .execute("DELETE FROM todos WHERE id = $1", &[&id])
        .await
        .map_err(db_error)?;
    if deleted == 0 {
        return Err(Error::not_found("no such todo"));
    }
    Ok(Response::empty().status(StatusCode::NO_CONTENT))
}

#[tokio::main]
async fn main() -> Result<()> {
    let url = std::env::var("DATABASE_URL")
        .map_err(|_| Error::internal("set DATABASE_URL (see the top of src/main.rs)"))?;
    let (client, connection) = tokio_postgres::connect(&url, NoTls)
        .await
        .map_err(|e| Error::internal("cannot connect to PostgreSQL").with_source(e))?;
    tokio::spawn(async move {
        if let Err(error) = connection.await {
            eprintln!("PostgreSQL connection ended: {error}");
        }
    });
    client
        .batch_execute(
            "CREATE TABLE IF NOT EXISTS todos (
                 id BIGSERIAL PRIMARY KEY,
                 title TEXT NOT NULL,
                 done BOOLEAN NOT NULL DEFAULT FALSE
             )",
        )
        .await
        .map_err(|e| Error::internal("cannot create the todos table").with_source(e))?;
    let app = App::with_state(Arc::new(Db(client)))
        .get("/todos", list)
        .post("/todos", create)
        .get("/todos/{id}", show)
        .patch("/todos/{id}", update)
        .delete("/todos/{id}", remove);
    let listen = std::env::var("PACA_LISTEN").unwrap_or_else(|_| "127.0.0.1:8080".into());
    Server::bind(&listen).mount("localhost", app).run_async().await
}
