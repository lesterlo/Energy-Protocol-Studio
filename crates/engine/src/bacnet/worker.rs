use super::*;
use ::bacnet::{Client, Link};
use std::{
    io,
    sync::mpsc::{self, TryRecvError},
    thread,
};

pub(super) enum Job {
    Discover(Address, Option<u32>, Option<u32>),
    Browse(Device, u32),
    Read(Point, bool),
    Poll(Vec<Point>),
}

pub(super) enum Event {
    Opened(Address),
    Devices(Vec<Device>),
    Name(Address, u32, String),
    Page(Page),
    Sample(Sample),
    Watch(usize, Result<Sample, String>),
    Finished(Option<String>, Vec<Traffic>),
    Closed(Option<String>),
}

pub(super) fn spawn(config: Config) -> Result<Worker, String> {
    let (jobs, requests) = mpsc::channel();
    let (reply, events) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    thread::Builder::new()
        .name("bacnet".into())
        .spawn(move || {
            let result = run(config, requests, &reply, stop);
            let _ = reply.send(Event::Closed(result.err().map(|e| e.to_string())));
        })
        .map_err(|e| e.to_string())?;
    Ok(Worker {
        jobs: Some(jobs),
        events,
        cancel,
        busy: true,
    })
}

fn run(
    config: Config,
    requests: Receiver<Job>,
    reply: &Sender<Event>,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    let link = match config.transport {
        Transport::Ip { bind, broadcast } => Link::udp(bind, broadcast)?,
        Transport::Mstp {
            path,
            baud,
            mac,
            max_master,
            max_info_frames,
        } => open_mstp(&path, baud, mac, max_master, max_info_frames)?,
    };
    let local = link.local_address()?;
    let mut client = Client::new(
        link,
        Duration::from_millis(config.timeout_ms.into()),
        config.retries,
    );
    let idle = Arc::new(AtomicBool::new(false));
    let _ = reply.send(Event::Opened(local));
    loop {
        let job = match requests.try_recv() {
            Ok(job) => job,
            Err(TryRecvError::Disconnected) => return Ok(()),
            Err(TryRecvError::Empty) => {
                // Keep token passing active even while another protocol is visible.
                client.idle(Duration::from_millis(10))?;
                continue;
            }
        };
        // A late Cancel must never interrupt idle token processing.
        client.set_cancel_flag(stop.clone());
        let result = execute(&mut client, job, reply);
        client.set_cancel_flag(idle.clone());
        let error = if stop.load(Ordering::Acquire) {
            None
        } else {
            result.err().map(|e| e.to_string())
        };
        if reply
            .send(Event::Finished(error, client.take_traffic()))
            .is_err()
        {
            return Ok(());
        }
    }
}

fn execute(client: &mut Client, job: Job, reply: &Sender<Event>) -> io::Result<()> {
    let event = match job {
        Job::Discover(target, low, high) => {
            let devices = client.discover(target, low, high)?;
            if devices.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "No I-Am replies before timeout. Check the target, interface and ID range.",
                ));
            }
            // A direct search adds at most one optional name read. Never
            // fan out confirmed requests in response to broadcast discovery.
            if target != Address::Broadcast
                && let [d] = devices.as_slice()
            {
                let property = Property {
                    object_type: DEVICE,
                    instance: d.instance,
                    property_id: OBJECT_NAME,
                    array_index: None,
                };
                if let Ok(values) = client.read(target, property)
                    && let [Value::String(name)] = values.as_slice()
                {
                    let _ = reply.send(Event::Name(target, d.instance, name.clone()));
                }
            }
            Event::Devices(devices)
        }
        Job::Browse(device, start) => Event::Page(browse(client, device, start)?),
        Job::Read(point, inspect) => Event::Sample(read(client, point, inspect, false)?),
        Job::Poll(points) => {
            for (i, point) in points.into_iter().enumerate() {
                let result = read(client, point, false, true);
                if result
                    .as_ref()
                    .is_err_and(|e| e.kind() == io::ErrorKind::Interrupted)
                {
                    break;
                }
                if reply
                    .send(Event::Watch(i, result.map_err(|e| e.to_string())))
                    .is_err()
                {
                    break;
                }
            }
            return Ok(());
        }
    };
    let _ = reply.send(event);
    Ok(())
}

fn read(client: &mut Client, point: Point, inspect: bool, watch: bool) -> io::Result<Sample> {
    let start = Instant::now();
    let property = point.property;
    let readings = if inspect || (watch && property.property_id == PRESENT_VALUE) {
        client.read_multiple(point.address, &common(property, inspect))?
    } else {
        vec![Reading {
            property,
            result: Ok(client.read(point.address, property)?),
        }]
    };
    if watch {
        let values = readings[0]
            .result
            .as_ref()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, *e))?;
        if values.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Missing value"));
        }
    }
    Ok(Sample {
        point,
        time: SystemTime::now(),
        latency: start.elapsed(),
        readings,
    })
}

fn browse(client: &mut Client, device: Device, start: u32) -> io::Result<Page> {
    let address = device.address;
    let list = Property {
        object_type: DEVICE,
        instance: device.instance,
        property_id: OBJECT_LIST,
        array_index: Some(0),
    };
    let count = match client.read(address, list)?.as_slice() {
        [Value::Unsigned(count)] if *count < u32::MAX => *count,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid Object_List length",
            ));
        }
    };
    let mut page = Page {
        device,
        count,
        start,
        objects: vec![],
        errors: vec![],
    };
    for index in start..=count.min(start.saturating_add(PAGE_SIZE - 1)) {
        let result = client.read(
            address,
            Property {
                array_index: Some(index),
                ..list
            },
        );
        let (object_type, instance) = match result {
            Ok(v) => match v.as_slice() {
                [Value::ObjectId(t, n)] => (*t, *n),
                _ => {
                    page.errors
                        .push(format!("Object_List[{index}]: expected an object ID"));
                    continue;
                }
            },
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
            Err(e) => {
                page.errors.push(format!("Object_List[{index}]: {e}"));
                continue;
            }
        };
        let property = Property {
            object_type,
            instance,
            property_id: OBJECT_NAME,
            array_index: None,
        };
        let name = match client.read(address, property) {
            Ok(v) => display_values(&v),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
            Err(e) => {
                page.errors.push(format!(
                    "{} Object Name: {e}",
                    object_label(object_type, instance)
                ));
                String::new()
            }
        };
        page.objects.push(Object {
            object_type,
            instance,
            name,
        });
    }
    Ok(page)
}
